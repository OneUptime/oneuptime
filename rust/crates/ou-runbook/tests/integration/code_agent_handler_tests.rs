//! What the code agent's task handlers put in a pull request.

use ou_runbook::{CodeFixTaskContext, CodeFixTaskType, TaskHandlerRegistry};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_private_record_stays_out_of_the_pull_request() -> TestResult {
    let registry = TaskHandlerRegistry::new();
    let handler = registry
        .get(CodeFixTaskType::FixException)
        .ok_or("no handler")?;
    let private = CodeFixTaskContext {
        task_id: "task-1".to_string(),
        task_type: CodeFixTaskType::FixException,
        code_repository_id: "repo-1".to_string(),
        base_branch: "main".to_string(),
        subject_title: "Payroll export leaks salaries".to_string(),
        analysis_markdown: "The salary column is in the CSV.".to_string(),
        subject_is_private: true,
        memory_brief: None,
        setup_command: None,
        build_command: None,
        test_command: None,
    };
    let pr = handler.build_pr_metadata(
        &private,
        "Fixed Payroll export leaks salaries. The salary column is in the CSV.",
    );
    assert!(!pr.body.contains("Payroll export"), "{}", pr.body);
    assert!(!pr.body.contains("salary column"), "{}", pr.body);
    assert!(
        pr.body
            .contains("Fixed [private-record]. [private-analysis]"),
        "{}",
        pr.body
    );

    // With no title or analysis there is nothing to take out.
    let blank = CodeFixTaskContext {
        subject_title: " ".to_string(),
        analysis_markdown: String::new(),
        ..private
    };
    let pr = handler.build_pr_metadata(&blank, "Fixed the export.");
    assert!(pr.body.contains("Fixed the export."), "{}", pr.body);
    Ok(())
}
