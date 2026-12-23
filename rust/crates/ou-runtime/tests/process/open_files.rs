//! A program started with a low limit of open files, as Docker and Kubernetes start one,
//! raises it to the highest it may have (#17245). It is this test binary run again, as the
//! limit is the process's own.
#![cfg(unix)]

use ou_runtime::open_files;
use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Set for the process the test starts.
const ROLE: &str = "OU_TEST_OPEN_FILES_PROCESS";

const TEST: &str = "open_files::a_program_raises_the_limit_of_open_files_it_is_started_with";

#[test]
fn a_program_raises_the_limit_of_open_files_it_is_started_with() -> TestResult {
    if std::env::var_os(ROLE).is_some() {
        let limit = open_files::raise_limit().ok_or("no limit on this system")?;
        println!("started with: {:?}", limit.started_with);
        println!("now: {:?}", limit.now);
        // Asked again, it says the same.
        assert_eq!(open_files::raise_limit(), Some(limit));
        return Ok(());
    }
    // `sh` lowers the limit, says the highest there is, and becomes the program.
    let ended = Command::new("sh")
        .args(["-c", "ulimit -Sn 256; ulimit -Hn; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe()?)
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, "1")
        .output()?;
    let printed = String::from_utf8_lossy(&ended.stdout);
    assert!(
        ended.status.success(),
        "{printed}{}",
        String::from_utf8_lossy(&ended.stderr)
    );
    let highest = printed.lines().next().unwrap_or_default();
    assert!(printed.contains("started with: Some(256)"), "{printed}");
    match highest.parse::<u64>() {
        Ok(highest) => assert!(
            printed.contains(&format!("now: Some({highest})")),
            "{printed}"
        ),
        // "unlimited": it has more than it was started with.
        Err(_) => assert!(!printed.contains("now: Some(256)"), "{printed}"),
    }
    Ok(())
}
