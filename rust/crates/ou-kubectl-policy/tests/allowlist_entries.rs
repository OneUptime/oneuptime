//! What a Kubernetes cluster's kubectl allowlist may hold: each entry of
//! `fixtures/allowlist_entries.json` is refused in the words the Dashboard's
//! own policy refuses it with (`KubectlPolicy.describeAllowlistPatternProblem`,
//! which `Scripts/RustCodegen/GenerateKubectlAllowlistEntries.js` asks), and
//! kept where that keeps it.

use ou_kubectl_policy::{allowlist_entry_problem, read_allowlist_entry};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn an_entry_is_judged_as_the_dashboard_judges_it() -> TestResult {
    let answers: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/allowlist_entries.json"))?;
    assert!(
        answers.len() > 50,
        "the fixture holds {} entries",
        answers.len()
    );
    for answer in &answers {
        let entry = answer
            .get("entry")
            .and_then(Value::as_str)
            .ok_or("an answer names no entry")?;
        let problem = answer.get("problem").and_then(Value::as_str);
        assert_eq!(
            allowlist_entry_problem(entry).as_deref(),
            problem,
            "{entry:?}"
        );
        // What matches commands reads exactly the entries a save keeps.
        assert_eq!(
            read_allowlist_entry(entry).is_ok(),
            problem.is_none(),
            "{entry:?}"
        );
    }
    Ok(())
}

#[test]
fn a_kept_entry_is_read_without_its_kubectl() {
    assert_eq!(
        read_allowlist_entry("Kubectl scale deployment/web --replicas *"),
        Ok(["scale", "deployment/web", "--replicas", "*"]
            .map(str::to_string)
            .to_vec())
    );
    assert_eq!(
        read_allowlist_entry("rollout restart deployment/web -n web"),
        Ok(["rollout", "restart", "deployment/web", "-n", "web"]
            .map(str::to_string)
            .to_vec())
    );
}
