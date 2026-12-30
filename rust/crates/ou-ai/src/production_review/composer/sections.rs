//! Review body sections: SLO error budget, exceptions, operations, and data changes.

use super::super::limits::PRODUCTION_REVIEW_WINDOWS;
use super::super::report::{
    has_production_signal, has_slo_budget_signal, notable_incidents, short_sha,
    ProductionReviewExceptionJson, ProductionReviewFrozenSloJson, ProductionReviewOperationJson,
    ProductionReviewOperationMatch, ProductionReviewPosting,
    ProductionReviewPullRequestClassification, ProductionReviewSloFreezeCheckEnforcement,
    ProductionReviewWhere,
};
use super::*;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_markdown::escape::{FeedMarkdown, MarkdownText};
use text::{
    format_age, format_count, format_duration, format_percent, github_safe_ai_text,
    github_safe_cell, github_safe_text, plural, without_trailing_slashes,
};

/// The review itself (`reviewBody`): the lead, the SLO error budget, then what production shows
/// - under OneUptime AI's read of what to watch, when there is one.
pub(super) fn review_body(input: &CommentInput<'_>) -> MarkdownText {
    let report = input.report;
    let slo_section = slo_error_budget_section(input);
    if !has_production_signal(report) {
        if !slo_section.is_empty() {
            return join_said(&[lead(input), slo_section], "\n\n");
        }
        return nothing_found(input);
    }
    let facts = join_said(
        &[
            data_section(input),
            exceptions_section(input),
            operations_section(input),
            hot_functions_section(input),
            incidents_section(input),
            deploys_section(input),
            suspect_commits_section(input),
        ],
        "\n\n",
    );
    let lead = lead(input);
    if report.points.is_empty() {
        return join_said(&[lead, slo_section, facts], "\n\n");
    }
    let points: Vec<MarkdownText> = report
        .points
        .iter()
        .map(|point| FeedMarkdown::text_with_code(&github_safe_ai_text(Some(&point.text), 400)))
        .collect();
    join_said(
        &[
            lead,
            slo_section,
            md(&["**What to watch**"], &[]),
            bullet_list(&points),
            md(&["<details><summary>What production shows</summary>"], &[]),
            facts,
            md(&["</details>"], &[]),
        ],
        "\n\n",
    )
}

/// A number rounded to its hundredths, as `String(Math.round(x * 100) / 100)` writes it.
pub(super) fn hundredths(value: f64) -> String {
    let rounded = ou_model_hooks::js::round(value * 100.0) / 100.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        // The shortest decimal that is this double, as JavaScript writes it.
        let text = format!("{rounded}");
        text
    }
}

/// An active SLO error-budget deploy freeze or elevated burn callout (`sloErrorBudgetSection`),
/// for a review the comment shows.
pub(super) fn slo_error_budget_section(input: &CommentInput<'_>) -> MarkdownText {
    let Some(budget) = input.report.slo_error_budget.as_ref() else {
        return empty();
    };
    if !has_slo_budget_signal(input.report) {
        return empty();
    }
    let bullet = |slo: &ProductionReviewFrozenSloJson| {
        let name = github_safe_text(Some(&slo.slo_name), 80);
        let link = FeedMarkdown::link(
            t(&name),
            &link_to(input, &format!("service-level-objectives/{}", slo.slo_id)),
        );
        let service = match slo.service_name.as_deref() {
            Some(service) if !service.is_empty() => {
                let service = github_safe_text(Some(service), 80);
                md(&[" (", ")"], &[t(&service)])
            }
            _ => empty(),
        };
        let mut facts: Vec<MarkdownText> = Vec::new();
        if let Some(tier) = slo
            .policy_tier_name
            .as_deref()
            .filter(|tier| !tier.is_empty())
        {
            let tier = github_safe_text(Some(tier), 80);
            facts.push(md(&["tier **", "**"], &[t(&tier)]));
        }
        if let Some(remaining) = slo
            .error_budget_remaining_percentage
            .filter(|value| value.is_finite())
        {
            let remaining = hundredths(remaining);
            facts.push(md(&["", "% error budget remaining"], &[t(&remaining)]));
        }
        if let Some(burn) = slo.current_burn_rate.filter(|value| value.is_finite()) {
            let burn = hundredths(burn);
            facts.push(md(&["burn rate ", "x"], &[t(&burn)]));
        }
        if facts.is_empty() {
            md(&["", "", ""], &[m(&link), m(&service)])
        } else {
            let facts = join(&facts, ", ");
            md(&["", "", " — ", ""], &[m(&link), m(&service), m(&facts)])
        }
    };
    let listed: Vec<MarkdownText> = if budget.is_frozen {
        budget
            .frozen_slos
            .iter()
            .take(MAX_LISTED_IN_COMMENT)
            .map(bullet)
            .collect()
    } else {
        budget
            .burning_slos
            .as_deref()
            .unwrap_or_default()
            .iter()
            .take(MAX_LISTED_IN_COMMENT)
            .map(bullet)
            .collect()
    };
    let bullets = if listed.is_empty() {
        empty()
    } else {
        bullet_list(&listed)
    };
    let term = input.pull_request_term;
    if budget.flagged_as_feature_during_freeze {
        let badge = match (budget.escalates_check, budget.check_enforcement) {
            (Some(true), Some(ProductionReviewSloFreezeCheckEnforcement::Failure)) => {
                " · fails this check"
            }
            (Some(true), Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired)) => {
                " · check requires action"
            }
            _ => "",
        };
        let header = md(
            &[
                "**SLO error-budget deploy freeze** · deployments frozen",
                "",
            ],
            &[t(badge)],
        );
        let explanation = md(
            &["Deployments are frozen for linked services because an SLO error-budget policy tier prohibits non-critical releases. Hold non-fix feature changes until the error budget recovers, or label this ", " as a reliability fix or revert if it resolves the degradation."],
            &[t(term)],
        );
        return join_said(&[header, explanation, bullets], "\n\n");
    }
    if budget.is_frozen && budget.is_exempt_pull_request {
        let label = match budget.exemption_classification {
            Some(ProductionReviewPullRequestClassification::Revert) => "revert/rollback",
            Some(ProductionReviewPullRequestClassification::SecurityFix) => "security fix",
            _ => "reliability/fix",
        };
        let reason = match budget.exemption_reason.as_deref() {
            Some(reason) if !reason.is_empty() => {
                let reason = github_safe_text(Some(reason), 120);
                md(&[" (", ")"], &[t(&reason)])
            }
            _ => empty(),
        };
        let header = md(
            &["**SLO error-budget deploy freeze** · exempted (", ")"],
            &[t(label)],
        );
        let explanation = md(
            &[
                "Deployments are currently frozen for linked services, and this ",
                " is **exempted** as a ",
                " change",
                ".",
            ],
            &[t(term), t(label), m(&reason)],
        );
        return join_said(&[header, explanation, bullets], "\n\n");
    }
    let burn_kind = if budget.is_burn_rate_critical {
        "critical burn spike"
    } else {
        "elevated burn"
    };
    let burn_rate = budget
        .highest_burn_rate
        .filter(|rate| rate.is_finite())
        .map_or_else(String::new, |rate| {
            format!(" (up to {}x)", hundredths(rate))
        });
    let header = md(&["**SLO error-budget burn rate** · ", ""], &[t(burn_kind)]);
    let explanation = if budget.is_exempt_pull_request {
        md(
            &[
                "Linked SLO error budgets are burning rapidly",
                ". This ",
                " is classified as a reliability/fix change.",
            ],
            &[t(&burn_rate), t(term)],
        )
    } else {
        md(
            &[
                "Linked SLO error budgets are burning rapidly",
                ". Review risky feature changes carefully before merging.",
            ],
            &[t(&burn_rate)],
        )
    };
    join_said(&[header, explanation, bullets], "\n\n")
}

/// Which services the changed code runs in, and how busy they are (`lead`).
pub(super) fn lead(input: &CommentInput<'_>) -> MarkdownText {
    let services = &input.report.services[..input.report.services.len().min(3)];
    if services.is_empty() {
        return empty();
    }
    let mut named: Vec<MarkdownText> = services
        .iter()
        .map(|service| {
            let name = github_safe_text(Some(&service.name), 80);
            md(&["**", "**"], &[t(&name)])
        })
        .collect();
    let more = input.report.services.len() - services.len();
    if more > 0 {
        let more = plural(more as u64, "more service", "more services");
        named.push(md(&["", ""], &[t(&more)]));
    }
    let term = input.pull_request_term;
    if let [service] = services {
        if let Some(requests) = service.request_count {
            #[allow(clippy::cast_precision_loss)]
            let spans = format_count(requests as f64);
            let p99 = service
                .p99_ms
                .map_or_else(String::new, |p99| format!(", p99 {}", format_duration(p99)));
            return md(
                &[
                    "This ",
                    " changes code that runs in production in ",
                    " (",
                    " spans in the last hour",
                    ").",
                ],
                &[t(term), m(&named[0]), t(&spans), t(&p99)],
            );
        }
    }
    let listed = listing(&named);
    md(
        &["This ", " changes code that runs in production in ", "."],
        &[t(term), m(&listed)],
    )
}

pub(super) fn nothing_found(input: &CommentInput<'_>) -> MarkdownText {
    let report = input.report;
    let term = input.pull_request_term;
    if report.code_file_count == 0 {
        return md(
            &[
                "This ",
                " changes no code production runs, so production has nothing to say about it.",
            ],
            &[t(term)],
        );
    }
    if report.services.is_empty()
        && report
            .no_services_reason
            .as_deref()
            .is_some_and(|reason| !reason.is_empty())
    {
        let product = github_safe_text(Some(&input.product_name), 60);
        return md(
            &[
                "Production has nothing to say about this ",
                " yet: no service ",
                " monitors is known to run this repository's code.",
            ],
            &[t(term), t(&product)],
        );
    }
    let days = PRODUCTION_REVIEW_WINDOWS.exceptions_days.to_string();
    md(
        &["Nothing in production runs through this ", "'s changes: no exception thrown in them in the last ", " days, no traced operation or profiled function that runs them in the last hour, and no open incident or suspect deploy on their services."],
        &[t(term), t(&days)],
    )
}

pub(super) fn link_to(input: &CommentInput<'_>, path: &str) -> String {
    format!(
        "{}/{}/{path}",
        without_trailing_slashes(&input.dashboard_url),
        input.project_id
    )
}

pub(super) fn describe_where(exception: &ProductionReviewExceptionJson) -> MarkdownText {
    let location = match exception.line {
        Some(line) if line > 0 => format!("{}:{line}", exception.path),
        _ => exception.path.clone(),
    };
    let in_function = match exception.function_name.as_deref() {
        Some(function) if !function.is_empty() => {
            let code = FeedMarkdown::code(&github_safe_cell(Some(&format!("{function}()")), 120));
            md(&[" in ", ""], &[m(&code)])
        }
        _ => empty(),
    };
    let closeness = match exception.where_ {
        ProductionReviewWhere::ChangedLine => "a line this changes",
        ProductionReviewWhere::ChangedFunction => "a function this changes",
        ProductionReviewWhere::ChangedFile => "a file this changes",
    };
    let location = FeedMarkdown::code(&github_safe_cell(Some(&location), 160));
    md(
        &["", "", " · ", ""],
        &[m(&location), m(&in_function), t(closeness)],
    )
}

pub(super) fn exceptions_section(input: &CommentInput<'_>) -> MarkdownText {
    let all = &input.report.exceptions;
    let exceptions = &all[..all.len().min(MAX_LISTED_IN_COMMENT)];
    if exceptions.is_empty() {
        return empty();
    }
    let now = reviewed_at(input.report);
    let rows: Vec<MarkdownText> = exceptions
        .iter()
        .map(|exception| {
            let code = FeedMarkdown::code(&github_safe_cell(Some(&exception.exception_type), 80));
            let name = FeedMarkdown::link(
                m(&code),
                &link_to(input, &format!("exceptions/{}", exception.exception_id)),
            );
            let tags = [
                if exception.is_new { "new" } else { "" },
                if exception.is_unhandled {
                    "unhandled"
                } else {
                    ""
                },
            ]
            .iter()
            .filter(|tag| !tag.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
            let tags = if tags.is_empty() {
                String::new()
            } else {
                format!(" · {tags}")
            };
            #[allow(clippy::cast_precision_loss)]
            let occurrences = format_count(exception.occurrences as f64);
            let count = if exception.is_window_count {
                occurrences
            } else {
                format!("{occurrences} (all time)")
            };
            let where_ = describe_where(exception);
            let age = format_age(exception.last_seen_at.as_deref(), now);
            md(
                &["| ", "", " | ", " | ", " | ", " |"],
                &[m(&name), t(&tags), m(&where_), t(&count), t(&age)],
            )
        })
        .collect();
    let days = PRODUCTION_REVIEW_WINDOWS.exceptions_days.to_string();
    let mut table = vec![
        md(&["| Exception | Where | Count | Last seen |"], &[]),
        md(&["| --- | --- | ---: | --- |"], &[]),
    ];
    table.extend(rows);
    join_said(
        &[
            md(
                &["**Exceptions thrown in the changed code** · last ", " days"],
                &[t(&days)],
            ),
            join(&table, "\n"),
            more(
                all.len(),
                exceptions.len(),
                "exception",
                "exceptions",
                input,
            ),
        ],
        "\n\n",
    )
}

pub(super) fn describe_operation_match(operation: &ProductionReviewOperationJson) -> &'static str {
    match operation.matched_by {
        ProductionReviewOperationMatch::CodeAttribute => "its spans name a file this changes",
        ProductionReviewOperationMatch::Route => "serves a route this changes",
        ProductionReviewOperationMatch::FunctionName => "named after a function this changes",
    }
}

/// The traces explorer's address of a service's spans over a window
/// (`toTracesExplorerQueryParams` of its service and time, as `URLSearchParams` writes them).
pub(super) fn traces_query(service_id: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if !service_id.is_empty() {
        query.append_pair(
            "filters",
            &serde_json::json!([["primaryEntityId", service_id]]).to_string(),
        );
    }
    query.append_pair("range", "Custom");
    query.append_pair("start", &start.to_rfc3339_opts(SecondsFormat::Millis, true));
    query.append_pair("end", &end.to_rfc3339_opts(SecondsFormat::Millis, true));
    query.finish()
}

pub(super) fn operations_section(input: &CommentInput<'_>) -> MarkdownText {
    let all = &input.report.operations;
    let operations = &all[..all.len().min(MAX_LISTED_IN_COMMENT)];
    if operations.is_empty() {
        return empty();
    }
    let reviewed = reviewed_at(input.report);
    let start = reviewed - Duration::hours(PRODUCTION_REVIEW_WINDOWS.traces_hours);
    let rows: Vec<MarkdownText> = operations
        .iter()
        .map(|operation| {
            let error_rate = if operation.request_count > 0 {
                #[allow(clippy::cast_precision_loss)]
                let rate = operation.error_count as f64 / operation.request_count as f64 * 100.0;
                format_percent(rate)
            } else {
                "0%".to_string()
            };
            let name = FeedMarkdown::code(&github_safe_cell(Some(&operation.name), 120));
            let service = github_safe_cell(Some(&operation.service_name), 80);
            let link = FeedMarkdown::link(
                t(&service),
                &link_to(
                    input,
                    &format!(
                        "traces?{}",
                        traces_query(&operation.service_id, start, reviewed)
                    ),
                ),
            );
            #[allow(clippy::cast_precision_loss)]
            let spans = format_count(operation.request_count as f64);
            let p95 = format_duration(operation.p95_ms);
            md(
                &["| ", " | ", " | ", " | ", " | ", " | ", " |"],
                &[
                    m(&name),
                    m(&link),
                    t(&spans),
                    t(&error_rate),
                    t(&p95),
                    t(describe_operation_match(operation)),
                ],
            )
        })
        .collect();
    let mut table = vec![
        md(
            &["| Operation | Service | Spans | Errors | p95 | Why |"],
            &[],
        ),
        md(&["| --- | --- | ---: | ---: | ---: | --- |"], &[]),
    ];
    table.extend(rows);
    join_said(
        &[
            md(
                &["**Operations that run the changed code** · last hour"],
                &[],
            ),
            join(&table, "\n"),
            more(
                all.len(),
                operations.len(),
                "operation",
                "operations",
                input,
            ),
        ],
        "\n\n",
    )
}

pub(super) fn hot_functions_section(input: &CommentInput<'_>) -> MarkdownText {
    let all = &input.report.hot_functions;
    let functions = &all[..all.len().min(MAX_LISTED_IN_COMMENT)];
    if functions.is_empty() {
        return empty();
    }
    let lines: Vec<MarkdownText> = functions
        .iter()
        .map(|hot| {
            let function = FeedMarkdown::code(&github_safe_text(
                Some(&format!("{}()", hot.function_name)),
                120,
            ));
            let path = FeedMarkdown::code(&github_safe_text(Some(&hot.path), 160));
            let total = format_percent(hot.total_percent);
            let service = github_safe_text(Some(&hot.service_name), 80);
            let kind = github_safe_text(Some(&hot.profile_kind), 40);
            let own = format_percent(hot.self_percent);
            let changed = if hot.is_changed_function {
                ", and this changes it"
            } else {
                ""
            };
            md(
                &[
                    "",
                    " in ",
                    " takes ",
                    " of ",
                    "'s ",
                    " (",
                    " in its own code)",
                    ".",
                ],
                &[
                    m(&function),
                    m(&path),
                    t(&total),
                    t(&service),
                    t(&kind),
                    t(&own),
                    t(changed),
                ],
            )
        })
        .collect();
    join(
        &[
            md(
                &["**Hot functions in the changed code** · profiles, last hour"],
                &[],
            ),
            bullet_list(&lines),
        ],
        "\n\n",
    )
}

pub(super) fn incidents_section(input: &CommentInput<'_>) -> MarkdownText {
    let notable = notable_incidents(&input.report.incidents);
    let notable = &notable[..notable.len().min(MAX_LISTED_IN_COMMENT)];
    if notable.is_empty() {
        return empty();
    }
    let now = reviewed_at(input.report);
    let lines: Vec<MarkdownText> = notable
        .iter()
        .map(|incident| {
            let label = github_safe_text(Some(&incident.label), 40);
            let link = FeedMarkdown::link(
                t(&label),
                &link_to(input, &format!("incidents/{}", incident.incident_id)),
            );
            let facts = [
                incident
                    .severity
                    .as_deref()
                    .filter(|severity| !severity.is_empty())
                    .map(|severity| github_safe_text(Some(severity), 40))
                    .unwrap_or_default(),
                github_safe_text(incident.state.as_deref(), 40),
                format!("declared {}", format_age(Some(&incident.declared_at), now)),
            ]
            .into_iter()
            .filter(|fact| !fact.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
            match incident
                .mentions
                .as_deref()
                .filter(|mentions| !mentions.is_empty())
            {
                Some(mentions) => {
                    let named = FeedMarkdown::code(&github_safe_text(Some(mentions), 160));
                    md(
                        &["", " (", "): its root cause or postmortem names ", "."],
                        &[m(&link), t(&facts), m(&named)],
                    )
                }
                None => md(
                    &["", " (", ") is open on a service this changes."],
                    &[m(&link), t(&facts)],
                ),
            }
        })
        .collect();
    let total = input.report.incidents.total;
    let context = if total > notable.len() as u64 {
        let count = plural(total, "incident was", "incidents were");
        let days = PRODUCTION_REVIEW_WINDOWS.incidents_days.to_string();
        md(
            &["", " declared on these services in the last ", " days."],
            &[t(&count), t(&days)],
        )
    } else {
        empty()
    };
    join_said(
        &[md(&["**Incidents**"], &[]), bullet_list(&lines), context],
        "\n\n",
    )
}

pub(super) fn deploys_section(input: &CommentInput<'_>) -> MarkdownText {
    let all = &input.report.suspect_deploys;
    let deploys = &all[..all.len().min(MAX_LISTED_IN_COMMENT)];
    if deploys.is_empty() {
        return empty();
    }
    let now = reviewed_at(input.report);
    let lines: Vec<MarkdownText> = deploys
        .iter()
        .map(|deploy| {
            let version = match deploy
                .version
                .as_deref()
                .filter(|version| !version.is_empty())
            {
                Some(version) => {
                    let code = FeedMarkdown::code(&github_safe_text(Some(version), 60));
                    md(&[" (", ")"], &[m(&code)])
                }
                None => empty(),
            };
            let service = github_safe_text(Some(&deploy.service_name), 80);
            let age = format_age(Some(&deploy.at), now);
            let impact = github_safe_text(Some(&deploy.impact), 200);
            md(
                &["", "'s deploy ", "", " is a suspect: ", ""],
                &[t(&service), t(&age), m(&version), t(&impact)],
            )
        })
        .collect();
    join(
        &[md(&["**Recent deploys**"], &[]), bullet_list(&lines)],
        "\n\n",
    )
}

pub(super) fn suspect_commits_section(input: &CommentInput<'_>) -> MarkdownText {
    let all = input.report.suspect_commits.as_deref().unwrap_or_default();
    let commits = &all[..all.len().min(MAX_LISTED_IN_COMMENT)];
    if commits.is_empty() {
        return empty();
    }
    let is_merge_request = input.pull_request_term == "merge request";
    let lines: Vec<MarkdownText> = commits
        .iter()
        .map(|commit| {
            let sha = FeedMarkdown::code(&github_safe_text(Some(&commit.short_sha), 16));
            // The "!" or "#" written as the template's own text: a value that started the
            // piece would be escaped, and the code host would no longer link the number.
            let references: Vec<MarkdownText> = commit
                .pull_request_numbers
                .iter()
                .take(3)
                .map(|number| {
                    let number = number.to_string();
                    if is_merge_request {
                        md(&["!", ""], &[t(&number)])
                    } else {
                        md(&["#", ""], &[t(&number)])
                    }
                })
                .collect();
            let pull_requests = if references.is_empty() {
                empty()
            } else {
                let joined = join(&references, ", ");
                md(&[" (", ")"], &[m(&joined)])
            };
            let author = github_safe_text(Some(&commit.author), 80);
            let subject = github_safe_text(Some(&commit.subject), 160);
            let reason = github_safe_text(
                Some(
                    &commit
                        .reasons
                        .iter()
                        .take(2)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
                200,
            );
            let reason = if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            };
            md(
                &["", "", " by ", ": ", "", "."],
                &[
                    m(&sha),
                    m(&pull_requests),
                    t(&author),
                    t(&subject),
                    t(&reason),
                ],
            )
        })
        .collect();
    join(
        &[
            md(&["**Recent commits touching failing code**"], &[]),
            bullet_list(&lines),
        ],
        "\n\n",
    )
}

/// The watched tables the change's migrations and dbt models change (`dataSection`).
pub(super) fn data_section(input: &CommentInput<'_>) -> MarkdownText {
    let impacts = input.report.data_impact.as_deref().unwrap_or_default();
    if impacts.is_empty() {
        return empty();
    }
    let product = github_safe_text(Some(&input.product_name), 60);
    let lines: Vec<MarkdownText> = impacts
        .iter()
        .take(MAX_LISTED_IN_COMMENT)
        .map(|impact| {
            let mut parts: Vec<MarkdownText> = Vec::new();
            let services = &impact.services[..impact.services.len().min(3)];
            if !services.is_empty() {
                let mut named: Vec<MarkdownText> = services
                    .iter()
                    .map(|service| {
                        let name = github_safe_text(Some(&service.name), 80);
                        let used = describe_data_use(service);
                        md(&["**", "** (", ")"], &[t(&name), t(&used)])
                    })
                    .collect();
                if impact.services.len() > services.len() {
                    let more = plural(
                        (impact.services.len() - services.len()) as u64,
                        "more service",
                        "more services",
                    );
                    named.push(md(&["", ""], &[t(&more)]));
                }
                let listed = listing(&named);
                parts.push(md(&["used by ", ""], &[m(&listed)]));
            }
            if impact.downstream_count > 0 {
                let tables: Vec<MarkdownText> = impact
                    .downstream_tables
                    .iter()
                    .take(3)
                    .map(|table| FeedMarkdown::code(&github_safe_text(Some(&table.table), 120)))
                    .collect();
                let count = plural(impact.downstream_count, "table is", "tables are");
                let listed = listing(&tables);
                let ellipsis = if impact.downstream_count > tables.len() as u64 {
                    md(&[", …"], &[])
                } else {
                    empty()
                };
                parts.push(md(
                    &["", " built from it (", "", ")"],
                    &[t(&count), m(&listed), m(&ellipsis)],
                ));
            }
            let dashboards = impact.dashboards.as_deref().unwrap_or_default();
            if !dashboards.is_empty() {
                let mut named: Vec<MarkdownText> = dashboards
                    .iter()
                    .take(3)
                    .map(|dashboard| {
                        let name = github_safe_text(Some(&dashboard.name), 80);
                        let tool = github_safe_text(Some(&dashboard.tool), 40);
                        md(&["**", "** (", ")"], &[t(&name), t(&tool)])
                    })
                    .collect();
                if dashboards.len() > named.len() {
                    let more = plural((dashboards.len() - named.len()) as u64, "more", "more");
                    named.push(md(&["", ""], &[t(&more)]));
                }
                let listed = listing(&named);
                parts.push(md(
                    &["shown on ", " ", ""],
                    &[
                        t(if dashboards.len() == 1 {
                            "dashboard"
                        } else {
                            "dashboards"
                        }),
                        m(&listed),
                    ],
                ));
            }
            if !impact.data_products.is_empty() {
                let products: Vec<MarkdownText> = impact
                    .data_products
                    .iter()
                    .map(|product| {
                        let name = github_safe_text(Some(&product.name), 80);
                        match product.owner.as_deref().filter(|owner| !owner.is_empty()) {
                            Some(owner) => {
                                let owner = github_safe_text(Some(owner), 80);
                                md(&["**", "** (owned by ", ")"], &[t(&name), t(&owner)])
                            }
                            None => md(&["**", "**"], &[t(&name)]),
                        }
                    })
                    .collect();
                let listed = listing(&products);
                parts.push(md(
                    &["part of ", " ", ""],
                    &[
                        t(if impact.data_products.len() == 1 {
                            "data product"
                        } else {
                            "data products"
                        }),
                        m(&listed),
                    ],
                ));
            }
            if let Some(staging) = &impact.staging {
                parts.push(describe_staging(staging));
            }
            let dependents = if parts.is_empty() {
                md(&["nothing ", " sees depends on it yet"], &[t(&product)])
            } else {
                join(&parts, "; ")
            };
            let change = describe_data_change(impact);
            let path = FeedMarkdown::code(&github_safe_text(Some(&impact.path), 200));
            md(
                &["", " in ", ": ", "."],
                &[m(&change), m(&path), m(&dependents)],
            )
        })
        .collect();
    join_said(
        &[
            md(&["**Data this change touches**"], &[]),
            bullet_list(&lines),
            more(impacts.len(), lines.len(), "table", "tables", input),
        ],
        "\n\n",
    )
}

/// "And 3 more in OneUptime." under a list cut short (`more`).
pub(super) fn more(
    total: usize,
    listed: usize,
    one: &str,
    many: &str,
    input: &CommentInput<'_>,
) -> MarkdownText {
    if total <= listed {
        return empty();
    }
    let product = github_safe_text(Some(&input.product_name), 60);
    let label = format!(
        "And {} in {product}",
        plural(
            (total - listed) as u64,
            &format!("more {one}"),
            &format!("more {many}")
        )
    );
    let link = FeedMarkdown::link(t(&label), &input.review_url);
    md(&["", "."], &[m(&link)])
}

pub(super) fn footer(input: &CommentInput<'_>) -> MarkdownText {
    let sha = FeedMarkdown::code(&short_sha(&input.report.pull_request.head_sha));
    let term = input.pull_request_term;
    let product = github_safe_text(Some(&input.product_name), 60);
    let next = if input.updates_on_push {
        md(&["Updated when the ", " changes."], &[t(term)])
    } else if let Some(command) = input.review_command.as_deref().filter(|c| !c.is_empty()) {
        let code = FeedMarkdown::code(command);
        md(
            &[
                "Not updated on its own: ask again with ",
                " after new commits.",
            ],
            &[m(&code)],
        )
    } else if input.asks_again_in_product {
        let link = FeedMarkdown::link(t("Review again"), &input.review_url);
        md(
            &[
                "Not updated on its own: press ",
                " in ",
                " after new commits.",
            ],
            &[m(&link), t(&product)],
        )
    } else {
        md(
            &["Not updated on its own: ask again after new commits."],
            &[],
        )
    };
    let is_review = input.posting == ProductionReviewPosting::Review;
    let scope = if is_review {
        md(
            &[" · Aggregates only: no log line, message or personal data."],
            &[],
        )
    } else {
        empty()
    };
    let open = if is_review {
        let label = format!("Open in {product}");
        let link = FeedMarkdown::link(t(&label), &input.review_url);
        md(&[" · ", ""], &[m(&link)])
    } else {
        empty()
    };
    md(
        &["<sub>Reviewed at ", "", "", " · ", "</sub>"],
        &[m(&sha), m(&scope), m(&open), m(&next)],
    )
}
