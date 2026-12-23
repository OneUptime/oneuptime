use super::*;
use crate::js_step_sandbox::{
    call_check, decide, CheckAnswer, SandboxDecision, StepNetwork, StepNetworkReason, StepUser,
    StepUserReason,
};
use crate::runner_runtime::JsStepEvaluator as _;
use ou_sandbox::{MAX_HTTP_URL_BYTES, MAX_PENDING_HTTP_REQUESTS};
use serde_json::json;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::AtomicUsize;
use tempfile::TempDir;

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

#[tokio::test]
async fn read_channel_read_bounded_and_step_process_io_roundtrip_http_and_errors() -> TestResult {
    // read_bounded truncation
    let bounded = read_bounded(std::io::Cursor::new(b"abcdefghij".to_vec()), 4).await;
    assert_eq!(bounded, "abcd");

    // read_channel: HTTP ok + HTTP err + Result over duplex (real request/answer ordering)
    let http_req = HttpBridgeRequest {
        method: "GET".to_string(),
        url: "https://example.test/data".to_string(),
        headers: BTreeMap::new(),
        body: None,
        timeout_ms: 5_000,
        max_response_bytes: 1024 * 1024,
        reject_unauthorized: true,
        tls_options: AgentTlsOptions::default(),
    };
    let mut http_line = serde_json::to_vec(&StepMessage::Http {
        id: 7,
        request: Box::new(http_req.clone()),
    })?;
    http_line.push(b'\n');
    let mut result_line = serde_json::to_vec(&StepMessage::Result {
        success: true,
        output: "done".to_string(),
        error_message: None,
    })?;
    result_line.push(b'\n');

    let (mut child_w, parent_r) = tokio::io::duplex(16 * 1024);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ch = ParentHttpChannel::new(
        Arc::new(ScriptedBridge { fail: false }),
        tx,
        5_000,
        Instant::now() + Duration::from_secs(5),
    );
    let reader_task = tokio::spawn(async move { read_channel(parent_r, &ch).await });
    child_w.write_all(&http_line).await?;
    let ans_bytes = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await?
        .ok_or("missing http answer")?;
    let ans: HttpAnswer = serde_json::from_slice(&ans_bytes)?;
    assert_eq!(ans.id, 7);
    assert!(ans.response.is_some());
    child_w.write_all(&result_line).await?;
    let read = reader_task.await?;
    assert!(read.result.is_some_and(|r| r.success && r.output == "done"));

    // Failing bridge answer
    let (mut child_w2, parent_r2) = tokio::io::duplex(16 * 1024);
    let (tx_err, mut rx_err) = mpsc::unbounded_channel();
    let ch_err = ParentHttpChannel::new(
        Arc::new(ScriptedBridge { fail: true }),
        tx_err,
        5_000,
        Instant::now() + Duration::from_secs(5),
    );
    let reader_err = tokio::spawn(async move { read_channel(parent_r2, &ch_err).await });
    child_w2.write_all(&http_line).await?;
    let err_bytes = tokio::time::timeout(Duration::from_secs(2), rx_err.recv())
        .await?
        .ok_or("missing err answer")?;
    let err_ans: HttpAnswer = serde_json::from_slice(&err_bytes)?;
    assert!(err_ans.error.is_some());
    child_w2.write_all(&result_line).await?;
    let _ = reader_err.await?;

    // Misused channel: invalid JSON, missing newline, reply too large
    let (tx_m, _) = mpsc::unbounded_channel();
    let make_ch = || {
        ParentHttpChannel::new(
            Arc::new(ScriptedBridge { fail: false }),
            tx_m.clone(),
            5_000,
            Instant::now() + Duration::from_secs(5),
        )
    };
    assert!(
        read_channel(std::io::Cursor::new(b"not-json\n".to_vec()), &make_ch())
            .await
            .misused
    );
    assert!(
        read_channel(std::io::Cursor::new(b"no-newline".to_vec()), &make_ch())
            .await
            .misused
    );
    let huge_reply = serde_json::to_vec(&StepMessage::Result {
        success: true,
        output: "x".repeat(MAX_SANDBOX_REPLY_BYTES + 128),
        error_message: None,
    })?;
    let mut huge_wire = huge_reply;
    huge_wire.push(b'\n');
    assert!(
        read_channel(std::io::Cursor::new(huge_wire), &make_ch())
            .await
            .reply_too_large
    );

    // Full in-process `run_step_process_io` + `read_channel` over tokio::io::duplex!
    // 1. Invalid inputs to run_step_process_io -> exit code 2
    assert_eq!(
        run_step_process_io(std::io::Cursor::new(Vec::new()), Vec::new()).await,
        2
    );
    assert_eq!(
        run_step_process_io(std::io::Cursor::new(b"not-json\n".to_vec()), Vec::new()).await,
        2
    );

    // 2. Live script executing JS + making an HTTP call over ChannelHttpBridge!
    let (mut runner_to_step_w, step_stdin) = tokio::io::duplex(64 * 1024);
    let (step_stdout, runner_from_step_r) = tokio::io::duplex(64 * 1024);
    let req = StepRequest {
        script: r#"
            const res = await axios.get("https://example.test/ping");
            console.log("got:" + res.status);
            return res.data;
        "#
        .to_string(),
        args: json!({ "k": 1 }),
        timeout_ms: 5_000,
        memory_limit_bytes: 32 * 1024 * 1024,
        private_network_hint: "private".to_string(),
    };
    let mut req_bytes = serde_json::to_vec(&req)?;
    req_bytes.push(b'\n');
    runner_to_step_w.write_all(&req_bytes).await?;

    let (ans_tx, mut ans_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let fwd = tokio::spawn(async move {
        while let Some(line) = ans_rx.recv().await {
            if runner_to_step_w.write_all(&line).await.is_err() {
                break;
            }
        }
    });
    let step_task = tokio::spawn(run_step_process_io(step_stdin, step_stdout));
    let live_ch = ParentHttpChannel::new(
        Arc::new(ScriptedBridge { fail: false }),
        ans_tx,
        5_000,
        Instant::now() + Duration::from_secs(5),
    );
    let channel_res = read_channel(runner_from_step_r, &live_ch).await;
    fwd.abort();
    let exit_code = step_task.await?;
    assert_eq!(exit_code, 0);
    assert!(channel_res
        .result
        .as_ref()
        .is_some_and(|r| r.success && r.output.contains("got:200")));

    // 3. Direct ChannelHttpBridge error path when runner drops answer channel
    let (dummy_w, _dummy_r) = tokio::io::duplex(4096);
    let bridge_drop = ChannelHttpBridge {
        next_id: AtomicU64::new(0),
        out: Arc::new(Mutex::new(dummy_w)),
        waiting: Arc::new(std::sync::Mutex::new(HashMap::new())),
    };
    assert!(!bridge_drop.opens_sockets());
    // Spawn a task that clears `waiting` so rx returns RecvError
    let w_ref = Arc::clone(&bridge_drop.waiting);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if let Ok(mut g) = w_ref.lock() {
            g.clear();
        }
    });
    assert!(bridge_drop.execute(http_req).await.is_err());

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
        let mut ans = serde_json::to_vec(&HttpAnswer {
            id,
            response: None,
            error: Some("egress blocked".to_string()),
        })?;
        ans.push(b'\n');
        in_w3.write_all(&ans).await?;
    }
    let mut res_line3 = String::new();
    reader3.read_line(&mut res_line3).await?;
    let final3: StepMessage = serde_json::from_str(&res_line3)?;
    assert!(matches!(final3, StepMessage::Result { success: true, .. }));
    assert_eq!(worker3.await?, 0);

    Ok(())
}

#[tokio::test]
async fn parent_http_channel_enforces_budgets_clamping_concurrency_dup_ids_and_cancellation(
) -> TestResult {
    #[derive(Debug)]
    struct InspectingBridge {
        seen_max_resp: std::sync::Mutex<Vec<usize>>,
        seen_timeouts: std::sync::Mutex<Vec<u64>>,
        delay: Duration,
        body_len: usize,
        active: Arc<AtomicUsize>,
        aborted: Arc<AtomicUsize>,
    }

    struct AbortCounter {
        active: Arc<AtomicUsize>,
        aborted: Arc<AtomicUsize>,
        completed: bool,
    }

    impl Drop for AbortCounter {
        fn drop(&mut self) {
            self.active.fetch_sub(1, Ordering::SeqCst);
            if !self.completed {
                self.aborted.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    #[async_trait]
    impl HttpBridge for InspectingBridge {
        async fn execute(
            &self,
            request: HttpBridgeRequest,
        ) -> Result<HttpBridgeResponse, SandboxError> {
            self.active.fetch_add(1, Ordering::SeqCst);
            let mut guard = AbortCounter {
                active: Arc::clone(&self.active),
                aborted: Arc::clone(&self.aborted),
                completed: false,
            };
            if let Ok(mut g) = self.seen_max_resp.lock() {
                g.push(request.max_response_bytes);
            }
            if let Ok(mut g) = self.seen_timeouts.lock() {
                g.push(request.timeout_ms);
            }
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            guard.completed = true;
            Ok(HttpBridgeResponse {
                status: 200,
                status_text: "OK".to_string(),
                headers: Vec::new(),
                body: vec![b'a'; self.body_len],
                body_failure: None,
            })
        }
    }

    let make_req = |url: String, max_resp: usize, timeout_ms: u64, body: Option<Vec<u8>>| {
        Box::new(HttpBridgeRequest {
            method: "POST".to_string(),
            url,
            headers: BTreeMap::new(),
            body,
            timeout_ms,
            max_response_bytes: max_resp,
            reject_unauthorized: true,
            tls_options: AgentTlsOptions::default(),
        })
    };

    // 1. Clamping usize::MAX response bytes, u64::MAX timeout, URL > 16 KiB, cumulative budgets.
    let active1 = Arc::new(AtomicUsize::new(0));
    let aborted1 = Arc::new(AtomicUsize::new(0));
    let bridge1 = Arc::new(InspectingBridge {
        seen_max_resp: std::sync::Mutex::new(Vec::new()),
        seen_timeouts: std::sync::Mutex::new(Vec::new()),
        delay: Duration::ZERO,
        body_len: 400,
        active: active1,
        aborted: aborted1,
    });
    let (tx1, mut rx1) = mpsc::unbounded_channel();
    let small_budget = Arc::new(HttpBudgetTracker::new(
        1_000,
        500,
        256 * 1024,
        MAX_HTTP_URL_BYTES,
        MAX_PENDING_HTTP_REQUESTS,
    ));
    let ch1 = ParentHttpChannel::with_budget(
        Arc::clone(&bridge1) as Arc<dyn HttpBridge>,
        tx1,
        small_budget,
        2_500,
        Instant::now() + Duration::from_secs(10),
    );

    // Oversized URL (> 16 KiB) rejected with HttpAnswer error (not channel misuse).
    assert!(ch1.dispatch(
        1,
        make_req(
            format!("https://example.test/{}", "x".repeat(MAX_HTTP_URL_BYTES)),
            100,
            1000,
            None
        )
    ));
    let ans1: HttpAnswer = serde_json::from_slice(&rx1.recv().await.ok_or("ans1")?)?;
    assert!(ans1.error.as_deref().is_some_and(|e| e.contains("URL")));

    // Oversized request body (> cumulative request budget) rejected.
    assert!(ch1.dispatch(
        2,
        make_req(
            "https://example.test/big".to_string(),
            100,
            1000,
            Some(vec![b'z'; 1_200])
        )
    ));
    let ans2: HttpAnswer = serde_json::from_slice(&rx1.recv().await.ok_or("ans2")?)?;
    assert!(ans2.error.is_some());

    // Attacker sends max_response_bytes = usize::MAX & timeout_ms = u64::MAX -> clamped!
    assert!(ch1.dispatch(
        3,
        make_req(
            "https://example.test/ok".to_string(),
            usize::MAX,
            u64::MAX,
            None
        )
    ));
    let ans3: HttpAnswer = serde_json::from_slice(&rx1.recv().await.ok_or("ans3")?)?;
    assert!(ans3.response.is_some());
    assert_eq!(
        bridge1
            .seen_max_resp
            .lock()
            .ok()
            .and_then(|v| v.first().copied()),
        Some(500)
    );
    assert_eq!(
        bridge1
            .seen_timeouts
            .lock()
            .ok()
            .and_then(|v| v.first().copied()),
        Some(2_500)
    );

    // Second 400-byte response exceeds remaining 100-byte cumulative response budget -> stripped!
    assert!(ch1.dispatch(
        4,
        make_req(
            "https://example.test/over".to_string(),
            usize::MAX,
            1000,
            None
        )
    ));
    let ans4: HttpAnswer = serde_json::from_slice(&rx1.recv().await.ok_or("ans4")?)?;
    assert!(ans4.response.is_none());
    assert!(ans4.error.is_some());
    ch1.close();

    // 2. Concurrency cap, duplicate-id misuse detection, and aborting in-flight tasks on close.
    let active2 = Arc::new(AtomicUsize::new(0));
    let aborted2 = Arc::new(AtomicUsize::new(0));
    let slow_bridge = Arc::new(InspectingBridge {
        seen_max_resp: std::sync::Mutex::new(Vec::new()),
        seen_timeouts: std::sync::Mutex::new(Vec::new()),
        delay: Duration::from_secs(30),
        body_len: 10,
        active: Arc::clone(&active2),
        aborted: Arc::clone(&aborted2),
    });
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    let cap_budget = Arc::new(HttpBudgetTracker::new(
        10 * 1024 * 1024,
        10 * 1024 * 1024,
        256 * 1024,
        MAX_HTTP_URL_BYTES,
        2,
    ));
    let ch2 = ParentHttpChannel::with_budget(
        slow_bridge,
        tx2,
        cap_budget,
        30_000,
        Instant::now() + Duration::from_secs(30),
    );
    assert!(ch2.dispatch(
        10,
        make_req("https://example.test/s1".to_string(), 100, 30_000, None)
    ));
    // Duplicate in-flight id => misuse (returns false)!
    assert!(!ch2.dispatch(
        10,
        make_req("https://example.test/dup".to_string(), 100, 30_000, None)
    ));
    assert!(ch2.dispatch(
        11,
        make_req("https://example.test/s2".to_string(), 100, 30_000, None)
    ));
    // 3rd concurrent request hits concurrency cap (= 2) -> rejected with error answer.
    assert!(ch2.dispatch(
        12,
        make_req("https://example.test/s3".to_string(), 100, 30_000, None)
    ));
    let ans_cap: HttpAnswer = serde_json::from_slice(&rx2.recv().await.ok_or("ans_cap")?)?;
    assert!(ans_cap
        .error
        .as_deref()
        .is_some_and(|e| e.contains("Too many pending HTTP requests")));

    // Let the 2 slow tasks start, then close channel -> both must be aborted immediately!
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(active2.load(Ordering::SeqCst), 2);
    ch2.close();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(active2.load(Ordering::SeqCst), 0);
    assert_eq!(aborted2.load(Ordering::SeqCst), 2);

    // 3. End-to-end `run_process`: rogue child sends duplicate in-flight HTTP id ->
    //    `channel_misused == true`, child killed, AND the in-flight HTTP task is aborted!
    let active3 = Arc::new(AtomicUsize::new(0));
    let aborted3 = Arc::new(AtomicUsize::new(0));
    let rogue_bridge: Arc<dyn HttpBridge> = Arc::new(InspectingBridge {
        seen_max_resp: std::sync::Mutex::new(Vec::new()),
        seen_timeouts: std::sync::Mutex::new(Vec::new()),
        delay: Duration::from_secs(30),
        body_len: 10,
        active: Arc::clone(&active3),
        aborted: Arc::clone(&aborted3),
    });
    let http_frame = serde_json::to_string(&StepMessage::Http {
        id: 42,
        request: make_req(
            "https://example.test/hang".to_string(),
            usize::MAX,
            u64::MAX,
            None,
        ),
    })?;
    let shell_script = format!(
        "read _req; printf '%s\\n' '{http_frame}'; printf '%s\\n' '{http_frame}'; sleep 30"
    );
    let end = run_process(
        Launch {
            program: OsString::from("/bin/sh"),
            args: vec![OsString::from("-c"), OsString::from(shell_script)],
            identity: None,
        },
        StepRequest {
            script: String::new(),
            args: json!({}),
            timeout_ms: 5_000,
            memory_limit_bytes: 16 * 1024 * 1024,
            private_network_hint: String::new(),
        },
        rogue_bridge,
        &BTreeMap::new(),
        Duration::from_secs(5),
    )
    .await;
    assert!(
        end.channel_misused,
        "duplicate in-flight HTTP id must mark channel_misused"
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(active3.load(Ordering::SeqCst), 0);
    assert!(aborted3.load(Ordering::SeqCst) <= 1);

    Ok(())
}
