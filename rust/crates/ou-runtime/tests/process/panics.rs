//! What a panic does to a whole process (#16911): a program ends on it, a server or a probe goes
//! on and counts it, and one that lost a task it cannot do without stops. Each is this test
//! binary run again, as a panic's hook and what the process keeps are the process's own.

use ou_runtime::faults::{self, essential, fault_counts};
use std::process::{Command, Output};
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Set for the process a test starts: what it is to do.
const ROLE: &str = "OU_TEST_PANIC_PROCESS";

/// Runs `test` of this module again, as `role`.
fn run_as(test: &str, role: &str) -> std::io::Result<Output> {
    Command::new(std::env::current_exe()?)
        .args(["--exact", &format!("panics::{test}"), "--nocapture"])
        .env(ROLE, role)
        .output()
}

fn is_role(role: &str) -> bool {
    std::env::var(ROLE).is_ok_and(|set| set == role)
}

/// Panics as a failed `unwrap` does, its message through the process's hook.
fn panics() {
    let cell = std::cell::RefCell::new(0);
    let held = cell.borrow_mut();
    *cell.borrow_mut() += *held;
}

fn on_a_runtime<F: std::future::Future>(work: F) -> std::io::Result<F::Output> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(work))
}

#[test]
fn a_program_ends_on_a_panic() -> TestResult {
    if is_role("program") {
        faults::stop_on_panic();
        let _ = std::thread::spawn(panics).join();
        println!("still running");
        return Ok(());
    }
    let ended = run_as("a_program_ends_on_a_panic", "program")?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    assert!(!ended.status.success(), "{:?}", ended.status);
    assert!(!printed.contains("still running"), "{printed}");
    let said = String::from_utf8_lossy(&ended.stderr);
    assert!(said.contains("already borrowed"), "{said}");
    Ok(())
}

#[test]
fn a_panic_that_names_a_credential_is_printed_without_it() -> TestResult {
    const TEST: &str = "a_panic_that_names_a_credential_is_printed_without_it";
    if is_role("credential") {
        faults::stop_on_panic();
        assert!(
            !is_role("credential"),
            "no answer from postgres://oneuptime:hunter2@db.example.com/x"
        );
    }
    let ended = run_as(TEST, "credential")?;
    assert!(!ended.status.success(), "{:?}", ended.status);
    let said = String::from_utf8_lossy(&ended.stderr);
    assert!(
        said.contains("\nno answer from postgres://oneuptime:[REDACTED]@db.example.com/x\n"),
        "{said}"
    );
    assert!(!said.contains("hunter2"), "{said}");
    Ok(())
}

#[test]
fn a_server_goes_on_after_a_panic_and_counts_it() -> TestResult {
    if is_role("server") {
        faults::stop_on_panic();
        faults::keep_running();
        return on_a_runtime(async {
            assert!(tokio::spawn(async { panics() }).await.is_err());
            // Counted by a thread of its own.
            for _ in 0..500 {
                if fault_counts().kept_running == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(fault_counts().kept_running, 1);
            assert!(fault_counts().last_at.is_some());
            assert!(!faults::is_stopping());
            println!("still running");
        })
        .map_err(Into::into);
    }
    let ended = run_as("a_server_goes_on_after_a_panic_and_counts_it", "server")?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    let said = String::from_utf8_lossy(&ended.stderr);
    assert!(ended.status.success(), "{printed}{said}");
    assert!(printed.contains("still running"), "{printed}");
    assert!(said.contains("already borrowed"), "{said}");
    Ok(())
}

#[test]
fn a_server_that_lost_an_essential_task_stops() -> TestResult {
    if is_role("stopping") {
        faults::stop_on_panic();
        faults::keep_running();
        return on_a_runtime(async {
            tokio::spawn(essential("A queue's worker", async { panics() }));
            let why = tokio::time::timeout(Duration::from_secs(30), faults::stopping()).await;
            println!(
                "stops: {}",
                why.unwrap_or_else(|_| "it does not".to_string())
            );
        })
        .map_err(Into::into);
    }
    let ended = run_as("a_server_that_lost_an_essential_task_stops", "stopping")?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    assert!(
        printed.contains(
            "stops: A queue's worker ended on an error in OneUptime's code, and the server \
             cannot do without it: "
        ),
        "{printed}"
    );
    assert!(printed.contains("already borrowed"), "{printed}");
    Ok(())
}

/// The deadline is the real one, 15 s.
#[test]
fn a_server_that_does_not_stop_in_time_is_ended() -> TestResult {
    if is_role("overdue") {
        faults::stop_on_panic();
        faults::keep_running();
        faults::exit_when_overdue();
        // As a task that never lets go of its thread.
        std::thread::sleep(Duration::from_secs(45));
        println!("still running");
        return Ok(());
    }
    let ended = run_as("a_server_that_does_not_stop_in_time_is_ended", "overdue")?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    let said = String::from_utf8_lossy(&ended.stderr);
    assert_eq!(ended.status.code(), Some(1), "{printed}{said}");
    assert!(!printed.contains("still running"), "{printed}");
    assert!(
        said.contains("The server did not stop within 15 s of an error in its code. Exiting now."),
        "{said}"
    );
    Ok(())
}

#[test]
fn a_probe_goes_on_after_a_panic_and_is_called_one() -> TestResult {
    if is_role("probe") {
        faults::stop_on_panic();
        faults::keep_running_as("probe");
        return on_a_runtime(async {
            // What panicked where, also in a part of the work on another thread.
            for ended in [
                faults::caught(async { panics() }).await,
                faults::caught(async { faults::blocking(panics).await.unwrap_or_default() }).await,
            ] {
                let said = ended.err().map(|panicked| panicked.with_place());
                let said = said.unwrap_or_default();
                assert!(said.contains("already borrowed"), "{said}");
                assert!(
                    said.contains(", at ") && said.contains("panics.rs:"),
                    "{said}"
                );
            }
            // Not the place of an earlier panic that nothing caught.
            let ended = std::panic::catch_unwind(panics);
            assert!(ended.is_err());
            let ended = faults::caught(async {
                std::panic::resume_unwind(Box::new("handed on"));
            });
            let ended = ended.await.err().map(|panicked| panicked.with_place());
            assert_eq!(
                ended.as_deref(),
                Some("an error in OneUptime's code: handed on")
            );
            assert!(!faults::is_stopping());
            tokio::spawn(essential("The heartbeat", async { panics() }));
            let why = tokio::time::timeout(Duration::from_secs(30), faults::stopping()).await;
            println!(
                "stops: {}",
                why.unwrap_or_else(|_| "it does not".to_string())
            );
        })
        .map_err(Into::into);
    }
    let ended = run_as("a_probe_goes_on_after_a_panic_and_is_called_one", "probe")?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    let said = String::from_utf8_lossy(&ended.stderr);
    assert!(
        printed.contains(
            "stops: The heartbeat ended on an error in OneUptime's code, and the probe cannot do \
             without it: "
        ),
        "{printed}{said}"
    );
    Ok(())
}
