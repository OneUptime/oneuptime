//! Scripts that run at the same time share what memory there is for them (#17888): each has 2 MB
//! at once, and all together 512 MB beyond that, with one script at a time that may go past it.

use async_trait::async_trait;
use ou_http_kit::BodyBudget;
use ou_sandbox::{
    HttpBridge, HttpBridgeAnswer, HttpBridgeRequest, HttpBridgeResponse, SandboxError,
    SandboxOptions, SandboxResult, SandboxRunner,
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What is shared is the process's: these tests run one after another where they have one.
static ALONE: Mutex<()> = Mutex::const_new(());

/// Answers each request after a while, and counts how many wait for an answer.
#[derive(Debug, Default)]
struct Answering {
    /// How long the body of an answer is that is read before it waits.
    reads: usize,
    now: AtomicUsize,
    most: AtomicUsize,
    all: AtomicUsize,
}

#[async_trait]
impl HttpBridge for Answering {
    async fn execute(
        &self,
        _request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        self.all.fetch_add(1, Ordering::SeqCst);
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.now.fetch_sub(1, Ordering::SeqCst);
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
        if !budget.take(self.reads) {
            return Err(SandboxError::HttpError("not read".to_string()));
        }
        Ok(HttpBridgeAnswer {
            response: self.execute(request).await?,
            is_counted: true,
        })
    }
}

impl Answering {
    /// Waits until so many requests were made.
    async fn until_asked(&self, times: usize) -> Result<(), tokio::time::error::Elapsed> {
        let reached = async {
            while self.all.load(Ordering::SeqCst) < times {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), reached).await
    }
}

/// Holds 100 MB while it waits for an answer.
const LARGE: &str = "const held = 'x'.repeat(100 * 1024 * 1024);
     await axios.get('https://example.com/');
     return held.length;";

async fn run(code: &str, bridge: Arc<Answering>, timeout_ms: u64) -> SandboxResult {
    let options = SandboxOptions {
        script_timeout_ms: timeout_ms,
        http_bridge: Some(bridge),
        ..SandboxOptions::default()
    };
    SandboxRunner::new().run_code(code, options).await
}

#[tokio::test]
async fn many_large_scripts_at_once_hold_no_more_than_they_share() -> TestResult {
    let _alone = ALONE.lock().await;
    let bridge = Arc::new(Answering::default());
    let mut scripts = JoinSet::new();
    for _ in 0..15 {
        scripts.spawn(run(LARGE, Arc::clone(&bridge), 30_000));
    }
    while let Some(ended) = scripts.join_next().await {
        let ended = ended?;
        assert_eq!(ended.script_error, None);
        assert_eq!(ended.return_value, json!(100 * 1024 * 1024));
    }
    // Five fit into what is shared, and one goes past it.
    let most = bridge.most.load(Ordering::SeqCst);
    assert!((2..=6).contains(&most), "{most} at the same time");
    Ok(())
}

#[tokio::test]
async fn a_small_script_waits_for_no_large_one() -> TestResult {
    let _alone = ALONE.lock().await;
    let bridge = Arc::new(Answering::default());
    let mut scripts = JoinSet::new();
    for _ in 0..12 {
        scripts.spawn(run(LARGE, Arc::clone(&bridge), 30_000));
    }
    bridge.until_asked(5).await?;
    let small = run(
        "return JSON.parse('[1, 2]').length;",
        Arc::clone(&bridge),
        5_000,
    );
    let small = small.await;
    assert_eq!(small.return_value, json!(2));
    assert_eq!(small.waited_ms, 0);
    let asked = bridge.all.load(Ordering::SeqCst);
    assert!(asked < 12, "all large scripts had their memory before it");
    Ok(())
}

#[tokio::test]
async fn the_time_a_script_waits_for_memory_is_not_its_own() -> TestResult {
    let _alone = ALONE.lock().await;
    const TIMEOUT_MS: u64 = 1_500;
    // It computes, so its time is up as soon as its timeout is over.
    let computes = "const held = 'x'.repeat(100 * 1024 * 1024);
         const until = Date.now() + 500;
         while (Date.now() < until) {}
         return held.length;";
    let started = Instant::now();
    let mut scripts = JoinSet::new();
    for _ in 0..30 {
        scripts.spawn(run(computes, Arc::default(), TIMEOUT_MS));
    }
    let mut longest_wait = 0;
    while let Some(ended) = scripts.join_next().await {
        let ended = ended?;
        assert_eq!(ended.script_error, None, "waited {} ms", ended.waited_ms);
        assert!(ended.elapsed_ms <= TIMEOUT_MS, "{} ms", ended.elapsed_ms);
        longest_wait = longest_wait.max(ended.waited_ms);
    }
    assert!(started.elapsed() > Duration::from_millis(TIMEOUT_MS));
    assert!(longest_wait > 1_000, "{longest_wait} ms");
    Ok(())
}

#[tokio::test]
async fn a_text_written_from_little_waits_before_it_is_written() -> TestResult {
    let _alone = ALONE.lock().await;
    // Neither holds much but the text it makes: 48 MB from 1 MB.
    let joins = "const part = 'x'.repeat(1024 * 1024);
         const text = new Array(48).fill(part).join('');
         await axios.get('https://example.com/');
         return text.length;";
    let writes = "const part = 'x'.repeat(1024 * 1024);
         const text = JSON.stringify(new Array(48).fill(part));
         await axios.get('https://example.com/');
         return text.length;";
    let bridge = Arc::new(Answering::default());
    let mut scripts = JoinSet::new();
    for _ in 0..12 {
        scripts.spawn(run(joins, Arc::clone(&bridge), 30_000));
        scripts.spawn(run(writes, Arc::clone(&bridge), 30_000));
    }
    while let Some(ended) = scripts.join_next().await {
        assert_eq!(ended?.script_error, None);
    }
    // 512 MB of texts of 48 MB, and one more.
    let most = bridge.most.load(Ordering::SeqCst);
    assert!((2..=11).contains(&most), "{most} at the same time");
    Ok(())
}

#[tokio::test]
async fn what_requests_send_and_read_counts_too() -> TestResult {
    let _alone = ALONE.lock().await;
    // Neither script holds much itself: one reads 9 MB, and one has 9 MB on their way.
    let reads = "await axios.get('https://example.com/');";
    let sends = "const body = 'x'.repeat(94 * 1024);
         const all = Array.from({ length: 100 }, () => axios.post('https://example.com/', body));
         await Promise.all(all);";
    for (code, bytes, requests) in [(reads, 9 * 1024 * 1024, 1), (sends, 0, 100)] {
        let bridge = Arc::new(Answering {
            reads: bytes,
            ..Answering::default()
        });
        let mut scripts = JoinSet::new();
        for _ in 0..80 {
            scripts.spawn(run(code, Arc::clone(&bridge), 30_000));
        }
        while let Some(ended) = scripts.join_next().await {
            assert_eq!(ended?.script_error, None);
        }
        // Each takes 8 MB of what is shared: there is room for 64, and one goes past it.
        let most = bridge.most.load(Ordering::SeqCst).div_ceil(requests);
        assert!((2..=65).contains(&most), "{most} at the same time: {code}");
    }
    Ok(())
}

#[tokio::test]
async fn a_request_s_timeout_stands_still_while_its_script_waits_for_memory() -> TestResult {
    let _alone = ALONE.lock().await;
    let bridge = Arc::new(Answering::default());
    let mut scripts = JoinSet::new();
    for _ in 0..12 {
        scripts.spawn(run(LARGE, Arc::clone(&bridge), 30_000));
    }
    bridge.until_asked(5).await?;
    let asks_first = "const asked = axios.get('https://example.com/', { timeout: 700 });
         await sleep(20);
         const held = 'x'.repeat(100 * 1024 * 1024);
         return (await asked).status;";
    let ended = run(asks_first, Arc::clone(&bridge), 30_000).await;
    assert_eq!(ended.script_error, None, "waited {} ms", ended.waited_ms);
    assert!(ended.waited_ms > 700, "{} ms", ended.waited_ms);
    Ok(())
}

#[tokio::test]
async fn a_script_whose_caller_is_gone_does_not_start_later() -> TestResult {
    let _alone = ALONE.lock().await;
    let bridge = Arc::new(Answering::default());
    let mut scripts = JoinSet::new();
    for _ in 0..12 {
        scripts.spawn(run(LARGE, Arc::clone(&bridge), 30_000));
    }
    // One at least has ended by then, and others have waited since before this one.
    bridge.until_asked(7).await?;
    let given_up = run(LARGE, Arc::clone(&bridge), 30_000);
    let ended = tokio::time::timeout(Duration::from_millis(100), given_up).await;
    assert!(ended.is_err(), "it waits for memory");
    while let Some(ended) = scripts.join_next().await {
        assert_eq!(ended?.script_error, None);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(bridge.all.load(Ordering::SeqCst), 12);
    Ok(())
}
