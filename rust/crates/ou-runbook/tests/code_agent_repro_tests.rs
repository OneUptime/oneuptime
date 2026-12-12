//! The code agent's Red-to-Green reproduction check.

use ou_runbook::{FixReproductionStatus, ReproductionPhaseState, ReproductionStateMachine};
use std::collections::BTreeMap;

#[test]
fn a_fix_is_verified_by_a_failing_run_an_edit_and_a_passing_run_in_that_order() {
    let mut repro = ReproductionStateMachine::new(true, None);
    // Passing before any fix reproduces nothing.
    repro.record_command("npm test", Some(0), false, BTreeMap::new());
    assert_eq!(repro.phase(), ReproductionPhaseState::Initial);
    assert_eq!(
        repro.finalize(),
        (
            FixReproductionStatus::NotReproduced,
            Vec::new(),
            Some("Did not observe both Red failure and post-fix Green pass.".to_string())
        )
    );
    repro.record_command("npm test", Some(1), false, BTreeMap::new());
    assert_eq!(repro.phase(), ReproductionPhaseState::RedConfirmed);
    // Passing again with no edit in between is no fix.
    repro.record_command("npm test", Some(0), false, BTreeMap::new());
    assert_eq!(repro.phase(), ReproductionPhaseState::RedConfirmed);
    assert_eq!(repro.finalize().0, FixReproductionStatus::NotReproduced);
    repro.record_source_edit();
    repro.record_command("npm test", Some(0), false, BTreeMap::new());
    assert_eq!(repro.phase(), ReproductionPhaseState::GreenConfirmed);
    // Once Green, later runs change nothing.
    repro.record_command("npm test", Some(1), false, BTreeMap::new());
    assert_eq!(repro.phase(), ReproductionPhaseState::GreenConfirmed);
    assert_eq!(
        repro.finalize(),
        (
            FixReproductionStatus::VerifiedRedToGreen,
            Vec::new(),
            Some("npm test".to_string())
        )
    );
}

#[test]
fn a_fix_that_weakens_its_test_is_not_verified() {
    let mut repro = ReproductionStateMachine::new(true, None);
    let test_file = "src/total.test.ts".to_string();
    repro.record_command(
        "npm test",
        Some(1),
        false,
        BTreeMap::from([(
            test_file.clone(),
            Some("expect(total).toBe(3);\n".to_string()),
        )]),
    );
    repro.record_source_edit();
    // The test passes because it is gone.
    repro.record_command(
        "npm test",
        Some(0),
        false,
        BTreeMap::from([(test_file.clone(), None)]),
    );
    let (status, findings, reason) = repro.finalize();
    assert_eq!(status, FixReproductionStatus::NotReproduced);
    assert_eq!(
        findings.iter().map(|f| f.kind.as_str()).collect::<Vec<_>>(),
        ["DeletedTestFile"]
    );
    assert_eq!(
        reason.as_deref(),
        Some("Reproduction test was weakened between Red and Green.")
    );
}
