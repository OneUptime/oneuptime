//! Deploy regression PR comment composition and git revert proposal builders.

use super::*;
use crate::code_task::present::utf16_prefix;
use crate::code_task::MAX_MESSAGE_LENGTH;
use crate::governance::untrusted_line;
use crate::production_review::composer::text::{
    format_count, format_duration, format_percent, github_safe_cell, github_safe_text,
};
use crate::production_review::report::ProductionReviewPosting;
use crate::suspect_commits::short_commit_sha;
use ou_code_host::kind::CodeRepositoryType;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use uuid::Uuid;

pub(super) fn error_rate_percent(error_span_count: u64, span_count: u64) -> f64 {
    if span_count == 0 {
        return 0.0;
    }
    (error_span_count as f64 / span_count as f64) * 100.0
}

fn build_deploy_regression_remediation_lines(
    input: &DeployRegressionCommentInput<'_>,
    product_name: &str,
    term: &str,
) -> Vec<MarkdownText> {
    let mut remediation_lines: Vec<MarkdownText> = Vec::new();
    if let Some(rb) = input
        .rollback_proposal
        .filter(|rb| rb.status == "Proposed" || rb.status == "AlreadyProposed")
    {
        let target_label = match (rb.namespace.as_deref(), rb.deployment_name.as_deref()) {
            (Some(ns), Some(dep)) if !ns.is_empty() && !dep.is_empty() => format!("{ns}/{dep}"),
            _ => "the Kubernetes Deployment".to_string(),
        };
        let cmd_code = FeedMarkdown::code(&github_safe_text(
            Some(rb.command.as_deref().unwrap_or("kubectl rollout undo")),
            160,
        ));
        let target_code = FeedMarkdown::code(&github_safe_text(Some(&target_label), 160));
        remediation_lines.push(
            FeedMarkdown::builder()
                .lit("A Kubernetes rollback (")
                .markdown(&cmd_code)
                .lit(") for ")
                .markdown(&target_code)
                .lit(" is waiting for approval in ")
                .text(product_name)
                .lit(".")
                .build(),
        );
        if let Some(warning) = rb.git_ops_warning.as_deref().filter(|s| !s.is_empty()) {
            let safe_warn = github_safe_text(Some(warning), 240);
            remediation_lines.push(
                FeedMarkdown::builder()
                    .lit("GitOps note: ")
                    .text(&safe_warn)
                    .build(),
            );
        }
    } else if let Some(rv) = input
        .revert_proposal
        .filter(|rv| rv.status == "Queued" || rv.status == "AlreadyQueued")
    {
        let _ = rv;
        remediation_lines.push(
            FeedMarkdown::builder()
                .text(product_name)
                .lit(" queued a Git revert ")
                .text(term)
                .lit(" task to revert the regressed deploy.")
                .build(),
        );
    } else if let Some(rv) = input.revert_proposal.filter(|rv| rv.status == "Available") {
        let short_shas: String = rv
            .revert_commit_shas
            .iter()
            .take(3)
            .map(|sha| short_commit_sha(sha))
            .collect::<Vec<_>>()
            .join(" ");
        if !short_shas.is_empty() {
            let sha_code = FeedMarkdown::code(&github_safe_text(Some(&short_shas), 80));
            remediation_lines.push(
                FeedMarkdown::builder()
                    .lit("A one-click Git revert ")
                    .text(term)
                    .lit(" is ready in ")
                    .text(product_name)
                    .lit(" (commits: ")
                    .markdown(&sha_code)
                    .lit(").")
                    .build(),
            );
        } else {
            remediation_lines.push(
                FeedMarkdown::builder()
                    .lit("A one-click Git revert ")
                    .text(term)
                    .lit(" is ready in ")
                    .text(product_name)
                    .lit(".")
                    .build(),
            );
        }
    }
    remediation_lines
}

/// Compose the production-regression alert comment posted on an offending PR
/// (`composeDeployRegressionComment`), obeying `ProductionReview`'s exact
/// public-repository privacy contract.
pub fn compose_deploy_regression_comment(input: &DeployRegressionCommentInput<'_>) -> String {
    let term = if input.pull_request_term.is_empty() {
        "pull request"
    } else {
        input.pull_request_term
    };
    let product_name = github_safe_text(
        Some(if input.product_name.is_empty() {
            "OneUptime"
        } else {
            input.product_name
        }),
        80,
    );
    let marker = build_deploy_regression_comment_marker(&input.evidence.change_id);
    let link_label = format!("View insight in {product_name}");
    let insight_link = FeedMarkdown::link(MarkdownArg::Text(&link_label), input.insight_url);

    if input.posting == ProductionReviewPosting::Link {
        let privacy_note = if input.is_public_repository != Some(false) {
            "Production telemetry is not posted on public repositories by default."
        } else {
            "This repository is configured to post links only."
        };
        let heading = FeedMarkdown::builder()
            .lit("### ")
            .text(&product_name)
            .lit(": Production regression detected")
            .build();
        let body = FeedMarkdown::builder()
            .lit("A post-deploy regression was detected in production after this ")
            .text(term)
            .lit(" shipped. ")
            .markdown(&insight_link)
            .lit(".")
            .build();
        return [
            marker,
            heading.into_string(),
            body.into_string(),
            format!("<sub>{privacy_note}</sub>"),
        ]
        .join("\n\n");
    }

    let evidence = input.evidence;
    let service_label = match input.service_name.filter(|s| !s.is_empty()) {
        Some(s) => github_safe_text(Some(s), 120),
        None => "Service".to_string(),
    };
    let change_title = github_safe_text(
        Some(if evidence.change_title.is_empty() {
            "deploy"
        } else {
            evidence.change_title.as_str()
        }),
        160,
    );
    let commit_sha = input.commit_sha.or(evidence.commit_sha.as_deref());
    let short_sha = commit_sha.map(short_commit_sha).filter(|s| !s.is_empty());

    let mut summary_bits: Vec<MarkdownText> = vec![FeedMarkdown::builder()
        .lit("**")
        .text(&service_label)
        .lit("** regressed after deploy **")
        .text(&change_title)
        .lit("**")
        .build()];

    if let (Some(prev), Some(curr)) = (
        evidence
            .previous_version
            .as_deref()
            .filter(|s| !s.is_empty()),
        evidence.version.as_deref().filter(|s| !s.is_empty()),
    ) {
        let prev_code = FeedMarkdown::code(&github_safe_text(Some(prev), 60));
        let curr_code = FeedMarkdown::code(&github_safe_text(Some(curr), 60));
        summary_bits.push(
            FeedMarkdown::builder()
                .lit("(")
                .markdown(&prev_code)
                .lit(" → ")
                .markdown(&curr_code)
                .lit(")")
                .build(),
        );
    } else if let Some(curr) = evidence.version.as_deref().filter(|s| !s.is_empty()) {
        let curr_code = FeedMarkdown::code(&github_safe_text(Some(curr), 60));
        summary_bits.push(
            FeedMarkdown::builder()
                .lit("(")
                .markdown(&curr_code)
                .lit(")")
                .build(),
        );
    }

    if let Some(sha) = short_sha {
        let sha_code = FeedMarkdown::code(&github_safe_text(Some(sha.as_str()), 40));
        summary_bits.push(
            FeedMarkdown::builder()
                .lit("at commit ")
                .markdown(&sha_code)
                .build(),
        );
    }

    if let Some(env) = evidence.environment.as_deref().filter(|s| !s.is_empty()) {
        let env_code = FeedMarkdown::code(&github_safe_text(Some(env), 60));
        summary_bits.push(
            FeedMarkdown::builder()
                .lit("in ")
                .markdown(&env_code)
                .build(),
        );
    }

    let summary_args: Vec<MarkdownArg<'_>> =
        summary_bits.iter().map(MarkdownArg::Markdown).collect();
    let joined_summary = FeedMarkdown::join(&summary_args, " ");

    let heading = FeedMarkdown::builder()
        .lit("### ")
        .text(&product_name)
        .lit(": Production regression detected after deploy")
        .build();

    let mut blocks: Vec<String> = vec![
        marker,
        heading.into_string(),
        format!(
            "{}. This {term} was included in the regressed deploy.",
            joined_summary.as_str()
        ),
    ];

    if !evidence.reasons.is_empty() {
        let safe_reasons: Vec<String> = evidence
            .reasons
            .iter()
            .take(MAX_LISTED_IN_COMMENT)
            .map(|r| github_safe_text(Some(r.as_str()), 220))
            .collect();
        let reason_args: Vec<MarkdownArg<'_>> = safe_reasons
            .iter()
            .map(|r| MarkdownArg::Text(r.as_str()))
            .collect();
        let bullets = FeedMarkdown::bullet_list(&reason_args, None);
        blocks.push(
            FeedMarkdown::builder()
                .lit("**What moved**\n")
                .markdown(&bullets)
                .build()
                .into_string(),
        );
    }

    let before_rate = format_percent(error_rate_percent(
        evidence.before.error_span_count,
        evidence.before.span_count,
    ));
    let after_rate = format_percent(error_rate_percent(
        evidence.after.error_span_count,
        evidence.after.span_count,
    ));

    let metrics_rows = [
        "| Signal | Before deploy | After deploy |".to_string(),
        "| --- | --- | --- |".to_string(),
        format!(
            "| Error rate | {} ({} / {}) | {} ({} / {}) |",
            github_safe_cell(Some(&before_rate), 40),
            format_count(evidence.before.error_span_count as f64),
            format_count(evidence.before.span_count as f64),
            github_safe_cell(Some(&after_rate), 40),
            format_count(evidence.after.error_span_count as f64),
            format_count(evidence.after.span_count as f64),
        ),
        format!(
            "| p99 latency | {} | {} |",
            github_safe_cell(Some(&format_duration(evidence.before.p99_ms)), 40),
            github_safe_cell(Some(&format_duration(evidence.after.p99_ms)), 40),
        ),
        format!(
            "| Exceptions | {} | {} |",
            format_count(evidence.before.exception_count as f64),
            format_count(evidence.after.exception_count as f64),
        ),
        format!(
            "| Window | {} min | {} min |",
            format_count(evidence.before.duration_minutes as f64),
            format_count(evidence.after.duration_minutes as f64),
        ),
    ];
    blocks.push(metrics_rows.join("\n"));

    if !evidence.new_exception_types.is_empty() {
        let exc_lines: Vec<MarkdownText> = evidence
            .new_exception_types
            .iter()
            .take(MAX_LISTED_IN_COMMENT)
            .map(|entry| {
                let code =
                    FeedMarkdown::code(&github_safe_text(Some(entry.exception_type.as_str()), 120));
                let cnt = format_count(entry.occurrence_count as f64);
                FeedMarkdown::builder()
                    .markdown(&code)
                    .lit(" (")
                    .text(&cnt)
                    .lit(")")
                    .build()
            })
            .collect();
        let exc_args: Vec<MarkdownArg<'_>> = exc_lines.iter().map(MarkdownArg::Markdown).collect();
        let bullets = FeedMarkdown::bullet_list(&exc_args, None);
        blocks.push(
            FeedMarkdown::builder()
                .lit("**New exception types**\n")
                .markdown(&bullets)
                .build()
                .into_string(),
        );
    }

    let remediation_lines = build_deploy_regression_remediation_lines(input, &product_name, term);
    if !remediation_lines.is_empty() {
        let rem_args: Vec<MarkdownArg<'_>> = remediation_lines
            .iter()
            .map(MarkdownArg::Markdown)
            .collect();
        let bullets = FeedMarkdown::bullet_list(&rem_args, None);
        blocks.push(
            FeedMarkdown::builder()
                .lit("**Remediation**\n")
                .markdown(&bullets)
                .build()
                .into_string(),
        );
    }

    blocks.push(format!(
        "<sub>{} · Aggregate metrics only — raw exception messages, logs, and attributes stay in {product_name}.</sub>",
        insight_link.as_str()
    ));

    blocks.join("\n\n")
}

/// Build a deterministic Git revert PR proposal (`buildGitRevertProposal`).
#[allow(clippy::too_many_arguments)]
pub fn build_git_revert_proposal(
    service_name: Option<&str>,
    evidence: &DeployRegressionEvidence,
    repository_id: Uuid,
    repository_full_name: &str,
    main_branch_name: Option<&str>,
    provider: CodeRepositoryType,
    commit_sha: &str,
    previous_commit_sha: Option<&str>,
    revert_commit_shas: &[String],
    offending_pull_requests: &[OffendingPullRequestEvidence],
) -> RevertProposalEvidence {
    let shas: Vec<String> = if !revert_commit_shas.is_empty() {
        revert_commit_shas
            .iter()
            .take(MAX_REVERT_COMMITS)
            .cloned()
            .collect()
    } else {
        vec![commit_sha.to_string()]
    };
    let pull_request_numbers: Vec<u64> =
        offending_pull_requests.iter().map(|pr| pr.number).collect();
    let pr_prefix = if provider == CodeRepositoryType::GitLab {
        "!"
    } else {
        "#"
    };
    let pr_term = provider.pull_request_term();
    let target_branch = main_branch_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main");
    let service_label = untrusted_line(service_name.unwrap_or("the service"), 120);
    let deploy_title = untrusted_line(
        if evidence.change_title.is_empty() {
            "regressed deploy"
        } else {
            evidence.change_title.as_str()
        },
        160,
    );

    let mut lines: Vec<String> = vec![
        format!(
            "Revert the regressed deploy of {service_label} (\"{deploy_title}\") and open a revert {pr_term} targeting `{target_branch}`."
        ),
        String::new(),
        "Target commits to revert (newest first):".to_string(),
    ];
    for sha in &shas {
        lines.push(format!("- {sha}"));
    }

    if let Some(prev) = previous_commit_sha.filter(|s| !s.is_empty()) {
        lines.push(format!("Previous healthy deploy commit: {prev}"));
    }

    if !pull_request_numbers.is_empty() {
        let pr_list = pull_request_numbers
            .iter()
            .map(|num| format!("{pr_prefix}{num}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Associated {pr_term}(s): {pr_list}"));
    }

    if !evidence.reasons.is_empty() {
        lines.push(String::new());
        lines.push("Measured post-deploy regression:".to_string());
        for reason in evidence.reasons.iter().take(5) {
            lines.push(format!("- {}", untrusted_line(reason, 220)));
        }
    }

    lines.push(String::new());
    lines.push(format!(
        "Instructions: Perform a clean `git revert` of the target commit(s) (preserving history, no unrelated edits or refactors), verify tests/build if available, and open a {pr_term} explaining which deploy regressed and the measured telemetry impact."
    ));

    let joined = lines.join("\n");
    let request_message = utf16_prefix(&joined, MAX_MESSAGE_LENGTH).to_string();

    RevertProposalEvidence {
        status: "Available".to_string(),
        code_repository_id: Some(repository_id.to_string()),
        repository_full_name: Some(repository_full_name.to_string()),
        revert_commit_shas: shas,
        previous_commit_sha: previous_commit_sha
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        pull_request_numbers,
        request_message: Some(request_message),
        ai_run_id: None,
        reason: None,
    }
}
