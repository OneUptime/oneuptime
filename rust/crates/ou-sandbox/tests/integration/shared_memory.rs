//! Scripts that run at the same time share what memory there is for them (#17888): each has 2 MB
//! at once, and all together 512 MB beyond that, with one script at a time that may go past it.
//!
//! The requests of these scripts wait at a [`Gate`] that the test opens, so how long a script
//! holds its memory does not depend on the machine.

use async_trait::async_trait;
use ou_http_kit::BodyBudget;
use ou_sandbox::js::DEADLINE_GRACE_MS;
use ou_sandbox::{
    HttpBridge, HttpBridgeAnswer, HttpBridgeRequest, HttpBridgeResponse, SandboxError,
    SandboxOptions, SandboxResult, SandboxRunner, DEFAULT_SCRIPT_TIMEOUT_MS,
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::error::Elapsed;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Ran = Result<SandboxResult, Elapsed>;

/// What is shared is the process's: these tests run one after another where they have one.
static ALONE: Mutex<()> = Mutex::const_new(());

/// Longer than anything here takes, on any machine.
const A_MINUTE: Duration = Duration::from_secs(60);
/// Time for a script to do what it should not, if it could.
const A_WHILE: Duration = Duration::from_millis(500);

/// Holds 127 MB until its request is answered.
const LARGE: &str = "const held = 'x'.repeat(127 * 1024 * 1024);
     await axios.get('https://example.com/');
     return held.length;";
/// How many of them have their memory at the same time: four hold all that is shared, and one
/// goes past it.
const LARGE_AT_ONCE: usize = 5;
/// The answer to a request of this address is 9 MB, which are read before the request comes to
/// the gate.
const LONG_ANSWER: &str = "https://example.com/long";

/// Answers requests once it is open, and counts them.
#[derive(Debug)]
struct Gate {
    door: Semaphore,
    came: AtomicUsize,
    waiting: AtomicUsize,
    most_waiting: AtomicUsize,
    long_answers: AtomicUsize,
}

#[async_trait]
impl HttpBridge for Gate {
    async fn execute(
        &self,
        _request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        let waiting = self.waiting.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_waiting.fetch_max(waiting, Ordering::SeqCst);
        self.came.fetch_add(1, Ordering::SeqCst);
        let _passes = self.door.acquire().await;
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: b"{}".to_vec(),
            body_failure: None,
        })
    }

    async fn execute_within(
        &self,
        request: HttpBridgeRequest,
        budget: &BodyBudget,
    ) -> Result<HttpBridgeAnswer, SandboxError> {
        if request.url == LONG_ANSWER {
            self.long_answers.fetch_add(1, Ordering::SeqCst);
            if !budget.take(9 * 1024 * 1024) {
                return Err(SandboxError::HttpError("not read".to_string()));
            }
        }
        Ok(HttpBridgeAnswer {
            response: self.execute(request).await?,
            is_counted: true,
        })
    }
}

impl Gate {
    fn closed() -> Arc<Self> {
        Arc::new(Self {
            door: Semaphore::new(0),
            came: AtomicUsize::new(0),
            waiting: AtomicUsize::new(0),
            most_waiting: AtomicUsize::new(0),
            long_answers: AtomicUsize::new(0),
        })
    }

    /// From now on each request passes, one after another.
    fn open(&self) {
        self.door.add_permits(1);
    }

    fn came(&self) -> usize {
        self.came.load(Ordering::SeqCst)
    }

    /// Starts `scripts` large ones, and waits until those that have their memory at the same
    /// time are here.
    async fn hold_all_memory(self: &Arc<Self>, scripts: usize) -> Result<JoinSet<Ran>, Elapsed> {
        let mut large = JoinSet::new();
        for _ in 0..scripts {
            large.spawn(run(LARGE.to_string(), Arc::clone(self), 60_000));
        }
        until(|| self.came() >= LARGE_AT_ONCE).await?;
        Ok(large)
    }

    fn start(self: &Arc<Self>, code: &str, timeout_ms: u64) -> JoinHandle<Ran> {
        tokio::spawn(run(code.to_string(), Arc::clone(self), timeout_ms))
    }
}

async fn until(is_so: impl Fn() -> bool) -> Result<(), Elapsed> {
    let looks = async {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(A_MINUTE, looks).await
}

async fn run(code: String, gate: Arc<Gate>, timeout_ms: u64) -> Ran {
    let options = SandboxOptions {
        script_timeout_ms: timeout_ms,
        http_bridge: Some(gate),
        ..SandboxOptions::default()
    };
    let runner = SandboxRunner::new();
    tokio::time::timeout(A_MINUTE, runner.run_code(&code, options)).await
}

/// Each large script gets to its end.
async fn all_end(mut large: JoinSet<Ran>) -> TestResult {
    while let Some(ended) = large.join_next().await {
        let ended = ended??;
        assert_eq!(ended.script_error, None);
        assert_eq!(ended.return_value, json!(127 * 1024 * 1024));
    }
    Ok(())
}

#[tokio::test]
async fn many_large_scripts_at_once_hold_no_more_than_they_share() -> TestResult {
    let _alone = ALONE.lock().await;
    let gate = Gate::closed();
    let large = gate.hold_all_memory(12).await?;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(gate.came(), LARGE_AT_ONCE);
    gate.open();
    all_end(large).await?;
    assert_eq!(gate.came(), 12);
    assert_eq!(gate.most_waiting.load(Ordering::SeqCst), LARGE_AT_ONCE);
    Ok(())
}

#[tokio::test]
async fn a_small_script_waits_for_no_large_one() -> TestResult {
    let _alone = ALONE.lock().await;
    let gate = Gate::closed();
    let large = gate.hold_all_memory(7).await?;
    let small = gate.start("return JSON.parse('[1, 2]').length;", 60_000);
    let small = small.await??;
    assert_eq!(small.return_value, json!(2));
    assert_eq!(small.waited_ms, 0);
    gate.open();
    all_end(large).await
}

#[tokio::test]
async fn the_time_a_script_waits_for_memory_is_not_its_own() -> TestResult {
    let _alone = ALONE.lock().await;
    let gate = Gate::closed();
    let large = gate.hold_all_memory(LARGE_AT_ONCE).await?;
    // It waits past its timeout, and past the time its caller waits beyond that.
    let started = Instant::now();
    let waits = "const held = 'x'.repeat(3 * 1024 * 1024);
         for (let step = 0; step < 1000; step++) {}
         return held.length;";
    let waits = gate.start(waits, DEFAULT_SCRIPT_TIMEOUT_MS);
    let its_time = Duration::from_millis(DEFAULT_SCRIPT_TIMEOUT_MS + DEADLINE_GRACE_MS);
    tokio::time::sleep(its_time + A_WHILE).await;
    gate.open();
    let ended = waits.await??;
    let whole_ms = started.elapsed().as_millis();
    assert_eq!(ended.script_error, None, "{ended:?}");
    assert!(ended.waited_ms > 0, "{ended:?}");
    // The time it says it has run leaves out what it waited.
    let said_ms = u128::from(ended.elapsed_ms + ended.waited_ms);
    assert!(said_ms <= whole_ms, "{ended:?} in {whole_ms} ms");
    all_end(large).await
}

#[tokio::test]
async fn a_request_s_timeout_stands_still_while_its_script_waits_for_memory() -> TestResult {
    let _alone = ALONE.lock().await;
    let (gate, later) = (Gate::closed(), Gate::closed());
    let large = gate.hold_all_memory(LARGE_AT_ONCE).await?;
    // Its second request comes once it has its memory.
    let asks_first = format!(
        "const asked = axios.get('https://example.com/', {{ timeout: {DEFAULT_SCRIPT_TIMEOUT_MS} }});
         await sleep(200);
         const held = 'x'.repeat(3 * 1024 * 1024);
         axios.get('https://example.com/');
         return (await asked).status;"
    );
    let asks_first = later.start(&asks_first, 60_000);
    until(|| later.came() == 1).await?;
    tokio::time::sleep(Duration::from_millis(DEFAULT_SCRIPT_TIMEOUT_MS) + A_WHILE).await;
    gate.open();
    until(|| later.came() == 2).await?;
    // Nearly all of the first request's time is left.
    tokio::time::sleep(A_WHILE).await;
    later.open();
    let ended = asks_first.await??;
    assert_eq!(ended.return_value, json!(200), "{ended:?}");
    assert!(ended.waited_ms > 0, "{ended:?}");
    all_end(large).await
}

/// The memory for a text is asked for while it is written, not once it is there.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_text_written_from_little_waits_before_it_is_written() -> TestResult {
    let _alone = ALONE.lock().await;
    let gate = Gate::closed();
    let large = gate.hold_all_memory(LARGE_AT_ONCE).await?;
    ou_testkit::forget_most_memory()?;
    let mut writers = Vec::new();
    for text in ["parts.join('')", "JSON.stringify(parts)"] {
        let before = ou_testkit::most_memory_kb()?;
        let code = format!(
            "const parts = new Array(20).fill('x'.repeat(1024 * 1024));
             return {text}.length > 20 * 1024 * 1024 - 1;"
        );
        writers.push(gate.start(&code, 60_000));
        tokio::time::sleep(A_WHILE).await;
        let written = ou_testkit::most_memory_kb()? - before;
        assert!(written < 20_000, "{text}: {written} kB");
    }
    gate.open();
    for writer in writers {
        let ended = writer.await??;
        assert_eq!(ended.return_value, json!(true), "{ended:?}");
    }
    all_end(large).await
}

#[tokio::test]
async fn what_requests_send_and_read_counts_too() -> TestResult {
    let _alone = ALONE.lock().await;
    let gate = Gate::closed();
    let large = gate.hold_all_memory(LARGE_AT_ONCE).await?;
    // None holds much itself: one reads 9 MB, one has 9 MB on their way, of which the 2 MB it has
    // at once are 21 requests, and one asks with an address of 9 MB.
    let reads = format!("await axios.get('{LONG_ANSWER}');");
    let sends = "const body = 'x'.repeat(94 * 1024);
         const all = Array.from({ length: 100 }, () => axios.post('https://example.com/', body));
         await Promise.all(all);";
    let asks = "const params = { ['n'.repeat(1000)]: Array(9000).fill(1) };
         await axios.get('https://example.com/', { params });";
    let mut scripts = Vec::new();
    for (code, requests_at_once) in [(reads.as_str(), 0), (sends, 21), (asks, 0)] {
        let before = gate.came();
        scripts.push(gate.start(code, 60_000));
        tokio::time::sleep(A_WHILE).await;
        let came = gate.came() - before;
        assert!(came <= requests_at_once, "{came} requests: {code}");
    }
    gate.open();
    for script in scripts {
        assert_eq!(script.await??.script_error, None);
    }
    all_end(large).await
}

#[tokio::test]
async fn a_script_whose_caller_is_gone_does_not_start_later() -> TestResult {
    let _alone = ALONE.lock().await;
    let gate = Gate::closed();
    let large = gate.hold_all_memory(LARGE_AT_ONCE).await?;
    let given_up = gate.start(&format!("await axios.get('{LONG_ANSWER}');"), 60_000);
    until(|| gate.long_answers.load(Ordering::SeqCst) == 1).await?;
    // It waits for the memory of its answer now.
    tokio::time::sleep(A_WHILE).await;
    given_up.abort();
    assert!(given_up.await.is_err());
    gate.open();
    all_end(large).await?;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(gate.came(), LARGE_AT_ONCE);
    Ok(())
}
