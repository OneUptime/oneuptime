//! A global Runner whose process holds a descriptor it inherited without close-on-exec runs no
//! JavaScript step, since a step's process runs beside its standard streams alone, and says why
//! and what to change - on the step and on its heartbeat - rather than "ended without a result"
//! (#15699).

use std::collections::BTreeMap;
use std::os::fd::AsRawFd;
use std::time::Duration;

use ou_runbook::js_step_process::{ProcessJsStepEvaluator, StepProcessCommand};
use ou_runbook::js_step_sandbox::{
    inherited_descriptors, StepSandboxPrograms, INHERITED_DESCRIPTORS_REMEDY,
};
use ou_runbook::runner_runtime::JsStepEvaluator as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_runner_holding_an_inherited_descriptor_runs_no_step_and_says_why() -> TestResult {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    // A descriptor this process hands down: open, its close-on-exec taken off.
    let file = std::fs::File::open("/dev/null")?;
    rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty())?;
    let fd = u32::try_from(file.as_raw_fd())?;
    assert!(inherited_descriptors().contains(&fd));

    let evaluator = ProcessJsStepEvaluator::trusting_this_process(StepProcessCommand {
        program: "/bin/bash".into(),
        args: vec!["-c".to_string(), "exit 0".to_string()],
        sandbox: StepSandboxPrograms::none(),
    });
    let ran = evaluator
        .evaluate_from_environment(
            "return 1;",
            &serde_json::json!({}),
            Duration::from_millis(500),
            &BTreeMap::new(),
        )
        .await;
    assert!(!ran.success);
    let message = ran.error_message.unwrap_or_default();
    assert!(
        message.starts_with("This global Runner did not run the JavaScript step: this Runner's process holds file descriptors it inherited without close-on-exec (")
            && message.contains(&fd.to_string())
            && message.ends_with(INHERITED_DESCRIPTORS_REMEDY),
        "{message}"
    );
    // The heartbeat says which, so the Global Runners page can say what to change.
    let report = evaluator.sandbox_report().await.unwrap_or_default();
    assert!(
        report["inheritedDescriptors"]
            .as_array()
            .is_some_and(|held| held.iter().any(|held| held.as_u64() == Some(u64::from(fd)))),
        "{report}"
    );

    // Closed on exec again, it is no longer one the Runner hands down.
    rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::CLOEXEC)?;
    assert!(!inherited_descriptors().contains(&fd));
    Ok(())
}
