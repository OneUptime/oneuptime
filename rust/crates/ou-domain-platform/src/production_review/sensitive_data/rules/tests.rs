//! Node's `ProductionReviewSensitiveDataEvalSet.test.ts`: the rules over recorded diffs. Every
//! pull request of Node's eval set (`PullRequestReviewEvalSet`, written out as
//! `pull_request_eval_diffs.json`) gets exactly the points it says - each by the name its rule
//! reads, its check, and whether it can fail the check - and no other.

use std::collections::HashSet;

use ou_ai::production_review::sensitive_report::{
    SensitiveDataLeakKind, INFRASTRUCTURE_LEAK_CHECK_IDS, SENSITIVE_DATA_LIMITS,
};
use serde::Deserialize;

use super::*;
use crate::data_security::checks::check_of;
use crate::data_security::risk::Sensitivity;

#[derive(Debug, Clone, Deserialize)]
struct EvalFile {
    filename: String,
    status: String,
    patch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvalPoint {
    check_id: String,
    subject: String,
    is_blocking: bool,
    #[serde(default)]
    sink: Option<String>,
    #[serde(default, rename = "where")]
    where_: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct EvalDiff {
    id: String,
    files: Vec<EvalFile>,
    points: Vec<EvalPoint>,
}

fn eval_diffs() -> Vec<EvalDiff> {
    serde_json::from_str(include_str!("pull_request_eval_diffs.json")).unwrap_or_default()
}

fn inputs(files: &[EvalFile]) -> Vec<SensitiveDataFileInput<'_>> {
    files
        .iter()
        .map(|file| SensitiveDataFileInput {
            filename: &file.filename,
            status: &file.status,
            patch: Some(&file.patch),
        })
        .collect()
}

fn find(files: &[EvalFile]) -> SensitiveDataRulesResult {
    find_sensitive_data(&inputs(files), &[])
}

fn diff(id: &str) -> EvalDiff {
    eval_diffs()
        .into_iter()
        .find(|diff| diff.id == id)
        .unwrap_or(EvalDiff {
            id: id.to_string(),
            files: Vec::new(),
            points: Vec::new(),
        })
}

#[test]
fn every_diff_of_the_eval_set_gets_exactly_its_points() {
    let diffs = eval_diffs();
    assert_eq!(diffs.len(), 57);
    for diff in &diffs {
        let candidates = find(&diff.files).candidates;
        let mut found: Vec<(String, String, bool)> = candidates
            .iter()
            .map(|candidate| {
                (
                    candidate.check_id.clone(),
                    candidate.subject.clone(),
                    candidate.is_blocking,
                )
            })
            .collect();
        found.sort();
        let mut expected: Vec<(String, String, bool)> = diff
            .points
            .iter()
            .map(|point| {
                (
                    point.check_id.clone(),
                    point.subject.clone(),
                    point.is_blocking,
                )
            })
            .collect();
        expected.sort();
        assert_eq!(found, expected, "{}", diff.id);
        // Where a value goes, and the table a column is added to, where the diff says.
        for point in &diff.points {
            let candidate = candidates.iter().find(|candidate| {
                candidate.subject == point.subject && candidate.check_id == point.check_id
            });
            if let Some(sink) = &point.sink {
                assert_eq!(
                    candidate
                        .and_then(|candidate| candidate.sink)
                        .map(|sink| sink.as_str()),
                    Some(sink.as_str()),
                    "{}: {}",
                    diff.id,
                    point.subject
                );
            }
            if let Some(where_) = &point.where_ {
                assert_eq!(
                    candidate.and_then(|candidate| candidate.where_.as_deref()),
                    Some(where_.as_str()),
                    "{}: {}",
                    diff.id,
                    point.subject
                );
            }
        }
    }
}

#[test]
fn the_eval_set_itself() {
    let diffs = eval_diffs();
    let ids: HashSet<&str> = diffs.iter().map(|diff| diff.id.as_str()).collect();
    assert_eq!(ids.len(), diffs.len());
    for diff in &diffs {
        for point in &diff.points {
            assert!(check_of(&point.check_id).is_some(), "{}", point.check_id);
        }
    }
    let mut kinds: Vec<&str> = Vec::new();
    for diff in &diffs {
        for candidate in find(&diff.files).candidates {
            if !kinds.contains(&candidate.kind.as_str()) {
                kinds.push(candidate.kind.as_str());
            }
        }
    }
    kinds.sort_unstable();
    assert_eq!(kinds, vec!["Infrastructure", "Migration", "Telemetry"]);
    assert!(diffs.iter().filter(|diff| diff.points.is_empty()).count() >= 4);
    for id in [
        "log-email-on-signup",
        "terraform-public-bucket",
        "migration-customer-ssn",
        "migration-password-hash-with-bcrypt",
    ] {
        assert!(ids.contains(id), "{id}");
    }
}

#[test]
fn what_a_point_says_for_the_issues_scenarios() {
    let signup = find(&diff("log-email-on-signup").files).candidates;
    assert_eq!(signup.len(), 1);
    let point = &signup[0];
    assert_eq!(point.kind, SensitiveDataLeakKind::Telemetry);
    assert_eq!(point.check_id, "sensitive-data-in-telemetry");
    assert_eq!(point.path, "services/checkout/src/signup.ts");
    assert_eq!(point.line, 11);
    assert_eq!(point.subject, "email");
    assert!(!point.is_blocking);
    assert!(point.text.contains("an email address"));
    assert!(point.text.contains("to a log"));
    let suggestion = point.suggestion.clone().unwrap_or_default();
    assert_eq!(
        suggestion.original,
        vec!["  logger.info(\"signup\", { email });"]
    );
    assert!(!suggestion.replacement.join("\n").contains("email }"));
    let bucket = find(&diff("terraform-public-bucket").files).candidates;
    assert_eq!(bucket.len(), 1);
    assert_eq!(bucket[0].kind, SensitiveDataLeakKind::Infrastructure);
    assert!(INFRASTRUCTURE_LEAK_CHECK_IDS.contains(&bucket[0].check_id.as_str()));
    assert_eq!(bucket[0].check_id, "public-read");
    assert!(bucket[0].is_blocking);
    assert!(bucket[0].text.contains("readable by anyone"));
    assert_eq!(bucket[0].is_store_known, Some(false));
    assert!(bucket[0]
        .suggestion
        .as_ref()
        .is_some_and(|suggestion| suggestion.replacement.join("\n").contains("private")));
    let ssn = find(&diff("migration-customer-ssn").files).candidates;
    assert_eq!(ssn.len(), 1);
    assert_eq!(ssn[0].kind, SensitiveDataLeakKind::Migration);
    assert_eq!(ssn[0].check_id, "new-personal-data-column");
    assert_eq!(ssn[0].subject, "customer_ssn");
    assert!(ssn[0].text.contains("US Social Security number"));
    let hashed = diff("migration-password-hash-with-bcrypt");
    assert!(hashed.points.is_empty());
    assert!(find(&hashed.files).candidates.is_empty());
}

#[test]
fn what_the_rules_read_and_how_much() {
    let signup = diff("log-email-on-signup");
    let file = &signup.files[0];
    let read = |filename: &str, status: &str, patch: Option<&str>| {
        find_sensitive_data(
            &[SensitiveDataFileInput {
                filename,
                status,
                patch,
            }],
            &[],
        )
        .candidates
    };
    assert!(read(&file.filename, "removed", Some(&file.patch)).is_empty());
    assert!(read(&file.filename, &file.status, None).is_empty());
    assert!(read(
        "node_modules/acme/src/signup.ts",
        &file.status,
        Some(&file.patch)
    )
    .is_empty());
    assert!(read("vendor/acme/signup.ts", &file.status, Some(&file.patch)).is_empty());
    assert!(read(
        "services/checkout/test/signup.test.ts",
        &file.status,
        Some(&file.patch)
    )
    .is_empty());
    assert!(read("docs/signup.md", &file.status, Some(&file.patch)).is_empty());
    let bucket = diff("terraform-public-bucket");
    let fixtures: Vec<EvalFile> = bucket
        .files
        .iter()
        .map(|each| EvalFile {
            filename: format!("test/fixtures/{}", each.filename),
            ..each.clone()
        })
        .collect();
    assert!(!find(&fixtures).candidates.is_empty());
    let lines: Vec<String> = (0..8)
        .map(|index| format!("logger.info(\"step\", {{ email{index}: email }});"))
        .collect();
    let patch = format!(
        "@@ -0,0 +1,{} @@\n{}",
        lines.len(),
        lines
            .iter()
            .map(|line| format!("+{line}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let names: Vec<String> = (0..5).map(|file| format!("src/step{file}.ts")).collect();
    let files: Vec<SensitiveDataFileInput<'_>> = names
        .iter()
        .map(|filename| SensitiveDataFileInput {
            filename,
            status: "added",
            patch: Some(&patch),
        })
        .collect();
    let result = find_sensitive_data(&files, &[]);
    assert_eq!(result.candidates.len(), SENSITIVE_DATA_LIMITS.max_points);
    assert_eq!(result.candidates.len() + result.more_count, 5 * 8);
    let login = diff("log-password-on-login");
    let both: Vec<EvalFile> = signup.files.iter().chain(&login.files).cloned().collect();
    let blocking: Vec<bool> = find(&both)
        .candidates
        .iter()
        .map(|candidate| candidate.is_blocking)
        .collect();
    assert_eq!(blocking, vec![true, false]);
}

#[test]
fn a_projects_own_data_type_is_read_too() {
    let result = find_sensitive_data(
        &[SensitiveDataFileInput {
            filename: "src/loyalty.ts",
            status: "added",
            patch: Some("@@ -0,0 +1,1 @@\n+logger.info(\"joined\", { loyaltyNumber });"),
        }],
        &[ProjectDataTypeHints {
            id: "custom:1111".to_string(),
            name: "Loyalty member number".to_string(),
            sensitivity: Sensitivity::Restricted,
            category: None,
            name_hints: vec!["loyalty number".to_string()],
        }],
    );
    assert_eq!(result.candidates.len(), 1);
    assert!(result.candidates[0].text.contains("loyalty member number"));
}
