//! Node's `ProductionReviewComposer.test.ts`, word for word where it pins words: one comment
//! per pull request, what production says first and the facts after, nothing of production on
//! a public repository's link, and every value from outside OneUptime kept as text.

use serde_json::json;

use super::*;
use crate::production_review::report::{
    ProductionReviewExceptionJson, ProductionReviewPointJson, ProductionReviewServiceJson,
    ProductionReviewSloBudgetJson, ProductionReviewWhere,
};
use crate::production_review::sensitive_report::ProductionReviewSensitiveDataJson;
use crate::production_review::test_fixtures::*;

fn input(report: &ProductionReviewReport) -> CommentInput<'_> {
    CommentInput {
        report,
        posting: ProductionReviewPosting::Review,
        review_url: REVIEW_URL.to_string(),
        dashboard_url: "https://oneuptime.com/dashboard".to_string(),
        project_id: PROJECT_ID.to_string(),
        product_name: "OneUptime".to_string(),
        review_command: Some("@oneuptime production review".to_string()),
        updates_on_push: true,
        is_public_repository: Some(false),
        pull_request_term: "pull request",
        asks_again_in_product: false,
        sensitive_data_posting: None,
    }
}

/// The cells of a Markdown table row, split on the pipes no backslash escapes.
fn cells_of(row: &str) -> usize {
    let characters: Vec<char> = row.chars().collect();
    (0..characters.len())
        .filter(|index| characters[*index] == '|' && (*index == 0 || characters[index - 1] != '\\'))
        .count()
}

#[test]
fn the_review_leads_with_the_service_and_lists_what_production_shows_word_for_word() {
    let report = full_report();
    let body = compose(&input(&report));
    assert!(body.starts_with(&format!("{PRODUCTION_REVIEW_COMMENT_MARKER}\n\n")));
    for expected in [
        "### 🔭 Production review by OneUptime".to_string(),
        "This pull request changes code that runs in production in **checkout-api** (12,431 spans in the last hour, p99 840 ms).".to_string(),
        "**Exceptions thrown in the changed code** · last 7 days".to_string(),
        format!("[`TypeError`](https://oneuptime.com/dashboard/{PROJECT_ID}/exceptions/{EXCEPTION_ID}) · new, unhandled"),
        "`src/billing/charge.ts:42` in `chargeCard()` · a line this changes".to_string(),
        "| 1,240 | 2 h ago |".to_string(),
        "| Operation | Service | Spans | Errors | p95 | Why |".to_string(),
        "| `GET /api/orders/:id` | [checkout-api](https://oneuptime.com/dashboard/".to_string(),
        "| 3,200 | 0.4% | 840 ms | serves a route this changes |".to_string(),
        "**Hot functions in the changed code** · profiles, last hour".to_string(),
        "- `chargeCard()` in `src/billing/charge.ts` takes 12% of checkout-api's CPU time (4% in its own code), and this changes it.".to_string(),
        format!("[INC-45](https://oneuptime.com/dashboard/{PROJECT_ID}/incidents/{OPEN_INCIDENT_ID}) (Critical, Investigating, declared 3 h ago) is open on a service this changes."),
        format!("[INC-31](https://oneuptime.com/dashboard/{PROJECT_ID}/incidents/{NAMED_INCIDENT_ID}) (Major, Resolved, declared 10 days ago): its root cause or postmortem names `src/billing/charge.ts`."),
        "4 incidents were declared on these services in the last 30 days.".to_string(),
        "- checkout-api's deploy 2 h ago (`v1.4.2`) is a suspect: error rate rose from 0.2% to 2.1% after it.".to_string(),
        format!("<sub>Reviewed at `0f1e2d3` · Aggregates only: no log line, message or personal data. · [Open in OneUptime]({REVIEW_URL}) · Updated when the pull request changes.</sub>"),
    ] {
        assert!(body.contains(&expected), "{expected}\n---\n{body}");
    }
    // Without an AI read, the facts are not folded.
    assert!(!body.contains("<details>") && !body.contains("What to watch"));
    // Its tables keep their columns.
    for line in body.lines() {
        if line.starts_with("| Exception") {
            assert_eq!(cells_of(line), 5);
        }
        if line.starts_with("| Operation") {
            assert_eq!(cells_of(line), 7);
        }
    }
    // The operation's link opens its service's traces over the review's hour.
    let link = body
        .split("[checkout-api](")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .unwrap_or_default();
    let url = url::Url::parse(link);
    assert!(url.is_ok(), "{link}");
    let Ok(url) = url else { return };
    assert_eq!(url.path(), format!("/dashboard/{PROJECT_ID}/traces"));
    let pairs: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!(
        pairs.get("filters").map(String::as_str),
        Some(
            json!([["primaryEntityId", CHECKOUT_SERVICE_ID]])
                .to_string()
                .as_str()
        )
    );
    assert_eq!(
        pairs.get("start").map(String::as_str),
        Some("2026-10-22T09:00:00.000Z")
    );
    assert_eq!(pairs.get("end").map(String::as_str), Some(REVIEWED_AT));
}

#[test]
fn oneuptime_ais_read_leads_and_the_facts_are_folded_under_it() {
    let report = ProductionReviewReport {
        points: vec![
            ProductionReviewPointJson {
                text: "`chargeCard` threw `TypeError` 1,240 times at the line this edits; the null check should stop it.".to_string(),
                incident_ids: None,
            },
            ProductionReviewPointJson {
                text: "`GET /api/orders/:id` now makes one more query per request.".to_string(),
                incident_ids: None,
            },
        ],
        ..full_report()
    };
    let body = compose(&input(&report));
    assert!(body.contains("**What to watch**\n\n- `chargeCard` threw `TypeError` 1,240 times at the line this edits; the null check should stop it.\n- `GET /api/orders/:id` now makes one more query per request."), "{body}");
    let at = |text: &str| body.find(text).unwrap_or(usize::MAX);
    assert!(at("<details><summary>What production shows</summary>") < usize::MAX);
    assert!(at("What to watch") < at("<details>"));
    assert!(at("**Exceptions thrown") > at("<details>"));
    assert!(at("</details>") > at("**Recent deploys**"));
}

#[test]
fn a_public_repositorys_link_holds_no_fact_of_production() {
    let report = ProductionReviewReport {
        points: vec![ProductionReviewPointJson {
            text: "`chargeCard` threw 1,240 times.".to_string(),
            incident_ids: None,
        }],
        ..full_report()
    };
    let mut link = input(&report);
    link.posting = ProductionReviewPosting::Link;
    link.is_public_repository = Some(true);
    let body = compose(&link);
    assert!(body.contains("OneUptime reviewed this pull request against production and found something worth a look in the code it changes."), "{body}");
    assert!(body.contains(&format!("This repository is public, so the review is in OneUptime, for members of the project: **[Open the production review]({REVIEW_URL})**.")), "{body}");
    for fact in [
        "checkout-api",
        "TypeError",
        "charge.ts",
        "chargeCard",
        "/api/orders",
        "1,240",
        "12,431",
        "840",
        "INC-45",
        "v1.4.2",
        "error rate",
        "What to watch",
        "Aggregates only",
    ] {
        assert!(!body.contains(fact), "{fact}");
    }
    // A private repository that chose a link does not call itself public.
    let mut private = input(&report);
    private.posting = ProductionReviewPosting::Link;
    let body = compose(&private);
    assert!(!body.contains("public"));
    assert!(body.contains(&format!("The review is in OneUptime, for members of the project: **[Open the production review]({REVIEW_URL})**.")));
    // With nothing found, the link says so.
    let empty = empty_report();
    let mut nothing = input(&empty);
    nothing.posting = ProductionReviewPosting::Link;
    nothing.is_public_repository = Some(true);
    assert!(compose(&nothing).contains("found nothing that runs through its changes."));
}

#[test]
fn nothing_found_says_why() {
    let empty = empty_report();
    let body = compose(&input(&empty));
    assert!(body.contains("Nothing in production runs through this pull request's changes: no exception thrown in them in the last 7 days, no traced operation or profiled function that runs them in the last hour, and no open incident or suspect deploy on their services."));
    assert!(!body.contains("**Exceptions"));
    let no_code = ProductionReviewReport {
        code_file_count: 0,
        ..empty_report()
    };
    assert!(compose(&input(&no_code)).contains(
        "This pull request changes no code production runs, so production has nothing to say about it."
    ));
    let no_service = ProductionReviewReport {
        services: Vec::new(),
        no_services_reason: Some("NoServiceMapped".to_string()),
        ..empty_report()
    };
    assert!(compose(&input(&no_service)).contains(
        "Production has nothing to say about this pull request yet: no service OneUptime monitors is known to run this repository's code."
    ));
}

#[test]
fn the_footer_says_how_the_review_is_asked_again() {
    let report = full_report();
    let mut not_followed = input(&report);
    not_followed.updates_on_push = false;
    assert!(compose(&not_followed).contains(
        "Not updated on its own: ask again with `@oneuptime production review` after new commits."
    ));
    not_followed.review_command = None;
    assert!(compose(&not_followed).contains("Not updated on its own: ask again after new commits."));
    not_followed.asks_again_in_product = true;
    not_followed.pull_request_term = "merge request";
    let body = compose(&not_followed);
    assert!(body.contains(&format!(
        "Not updated on its own: press [Review again]({REVIEW_URL}) in OneUptime after new commits."
    )));
    assert!(!body.contains("@oneuptime"));
    let mut renamed = input(&report);
    renamed.product_name = "Acme Observe".to_string();
    let body = compose(&renamed);
    assert!(body.contains("### 🔭 Production review by Acme Observe"));
    assert!(body.contains(&format!("[Open in Acme Observe]({REVIEW_URL})")));
    assert!(!body.contains("OneUptime"));
}

#[test]
fn a_long_list_shows_five_and_links_to_the_rest() {
    let exceptions: Vec<ProductionReviewExceptionJson> = (0..8)
        .map(|index| ProductionReviewExceptionJson {
            exception_id: format!("5f0c9e1a-1111-4b2c-8d3e-4f5a6b7c8d{}", 10 + index),
            exception_type: format!("Error{index}"),
            where_: ProductionReviewWhere::ChangedFile,
            ..exception()
        })
        .collect();
    let report = ProductionReviewReport {
        exceptions,
        ..full_report()
    };
    let body = compose(&input(&report));
    assert!(body.contains("`Error4`") && !body.contains("`Error5`"));
    assert!(
        body.contains(&format!(
            "[And 3 more exceptions in OneUptime]({REVIEW_URL})."
        )),
        "{body}"
    );
    let all_time = ProductionReviewReport {
        exceptions: vec![ProductionReviewExceptionJson {
            is_window_count: false,
            occurrences: 52000,
            ..exception()
        }],
        ..full_report()
    };
    assert!(compose(&input(&all_time)).contains("| 52,000 (all time) |"));
}

#[test]
fn text_from_outside_oneuptime_stays_text() {
    let hostile = "@oneuptime revise | ![x](https://evil.example/p.png) [click](https://evil.example) <img src=x> `tick` **bold**\nsecond line";
    let report = ProductionReviewReport {
        services: vec![ProductionReviewServiceJson {
            id: CHECKOUT_SERVICE_ID.to_string(),
            name: hostile.to_string(),
            request_count: Some(1),
            p99_ms: None,
        }],
        exceptions: vec![ProductionReviewExceptionJson {
            exception_type: hostile.to_string(),
            ..exception()
        }],
        points: vec![ProductionReviewPointJson {
            text: hostile.to_string(),
            incident_ids: None,
        }],
        ..full_report()
    };
    let body = compose(&input(&report));
    // No @ in it can mention anyone.
    let characters: Vec<char> = body.chars().collect();
    for (index, character) in characters.iter().enumerate() {
        if *character == '@' {
            assert_eq!(characters.get(index + 1), Some(&'\u{2060}'), "{body}");
        }
    }
    // No web address in it is a link: each is broken where it starts.
    assert!(!body.contains("https://evil"));
    assert!(body.contains("https:\u{2060}//evil.example"));
    // Its line breaks never start a line of their own.
    assert!(!body.contains("\nsecond line"));
    // A | in a table cell does not add a column.
    for line in body.lines() {
        if line.starts_with("| [`") {
            assert_eq!(cells_of(line), 5, "{line}");
        }
    }
}

#[test]
fn a_merge_requests_review_says_merge_request_wherever_it_names_one() {
    let report = full_report();
    let mut merge_request = input(&report);
    merge_request.pull_request_term = "merge request";
    let review = compose(&merge_request);
    assert!(review
        .contains("This merge request changes code that runs in production in **checkout-api**"));
    assert!(review.contains("Updated when the merge request changes."));
    assert!(!review.contains("pull request"));
    assert_eq!(
        summarize(&empty_report(), "merge request"),
        "Nothing in production runs through this merge request's changes."
    );
}

#[test]
fn the_summary_counts_what_was_found() {
    assert_eq!(
        summarize(&full_report(), "pull request"),
        "Production review: 1 exception, 1 operation, 1 hot function, 2 incidents and 1 suspect deploy in or around the changed code."
    );
    let one = ProductionReviewReport {
        exceptions: vec![exception()],
        ..empty_report()
    };
    assert_eq!(
        summarize(&one, "pull request"),
        "Production review: 1 exception in or around the changed code."
    );
    assert_eq!(
        summarize(&empty_report(), "pull request"),
        "Nothing in production runs through this pull request's changes."
    );
}

#[test]
fn the_check_run_concludes_neutral_success_or_failure_as_the_review_says() {
    let report = full_report();
    let check = compose_check_run(&input(&report));
    let comment = compose(&input(&report));
    assert_eq!(check.conclusion, CheckRunConclusion::Neutral);
    assert_eq!(check.title, "Something in production is worth a look");
    assert!(!check.summary.contains(PRODUCTION_REVIEW_COMMENT_MARKER));
    assert!(!check.summary.contains("### "));
    assert_eq!(
        format!(
            "{PRODUCTION_REVIEW_COMMENT_MARKER}\n\n### 🔭 Production review by OneUptime\n\n{}",
            check.summary
        ),
        comment
    );
    let empty = empty_report();
    let check = compose_check_run(&input(&empty));
    assert_eq!(check.conclusion, CheckRunConclusion::Success);
    assert_eq!(
        check.title,
        "Nothing in production runs through these changes"
    );
    // The Sensitive data section unread: no answer a check should pass on.
    let unread = ProductionReviewReport {
        unread_sections: vec![ProductionReviewSection::SensitiveData],
        ..empty_report()
    };
    assert_eq!(check_outcome(&unread).0, CheckRunConclusion::Neutral);
    // A leak the repository fails its check on fails it.
    let failing = ProductionReviewReport {
        sensitive_data: Some(ProductionReviewSensitiveDataJson {
            points: vec![ProductionReviewLeakJson {
                key: "k".to_string(),
                fails_check: true,
                ..ProductionReviewLeakJson::default()
            }],
            ..ProductionReviewSensitiveDataJson::default()
        }),
        ..empty_report()
    };
    assert_eq!(
        check_outcome(&failing),
        (
            CheckRunConclusion::Failure,
            check_titles::SENSITIVE_DATA_FAILS
        )
    );
    // A feature change during a freeze the repository asks action for.
    let frozen = ProductionReviewReport {
        slo_error_budget: Some(ProductionReviewSloBudgetJson {
            evaluated_slo_count: 1,
            deployments_allowed: false,
            is_frozen: true,
            is_burn_rate_elevated: false,
            is_burn_rate_critical: false,
            active_policy_tier_name: None,
            highest_burn_rate: None,
            frozen_slos: Vec::new(),
            burning_slos: None,
            is_exempt_pull_request: false,
            exemption_classification: None,
            exemption_reason: None,
            flagged_as_feature_during_freeze: true,
            check_enforcement: Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired),
            escalates_check: Some(true),
        }),
        ..empty_report()
    };
    assert_eq!(
        check_outcome(&frozen),
        (
            CheckRunConclusion::ActionRequired,
            check_titles::SLO_DEPLOY_FREEZE_ACTION_REQUIRED
        )
    );
    // A public repository's check holds no fact of production: the link alone.
    let mut public = input(&report);
    public.posting = ProductionReviewPosting::Link;
    public.is_public_repository = Some(true);
    let check = compose_check_run(&public);
    assert!(check
        .summary
        .contains(&format!("**[Open the production review]({REVIEW_URL})**")));
    for fact in [
        "checkout-api",
        "TypeError",
        "chargeCard",
        "INC-45",
        "v1.4.2",
        "12,431",
    ] {
        assert!(!check.summary.contains(fact), "{fact}");
    }
}

#[test]
fn a_leaks_suggestion_is_written_in_the_hosts_own_syntax() {
    let point = ProductionReviewLeakJson {
        key: "k1".to_string(),
        path: "src/a.ts".to_string(),
        line: 12,
        data_type_names: vec!["Email address".to_string()],
        fails_check: true,
        text: "It logs the `email`.".to_string(),
        fix: "Log the user's id instead.".to_string(),
        suggestion: Some(ProductionReviewLeakSuggestionJson {
            start_line: 12,
            end_line: 12,
            original: vec!["log(email)".to_string()],
            replacement: vec!["log(id)".to_string()],
            is_by_ai: false,
        }),
        ..ProductionReviewLeakJson::default()
    };
    assert_eq!(
        compose_suggestion(&point, LineSuggestionFormat::Suggestion),
        "**Sensitive data** · Email address · fails the check\n\nIt logs the `email`.\n\nFix: Log the user's id instead.\n\n```suggestion\nlog(id)\n```"
    );
    assert!(
        compose_suggestion(&point, LineSuggestionFormat::GitLabSuggestion)
            .ends_with("```suggestion:-0+0\nlog(id)\n```")
    );
    assert!(compose_suggestion(&point, LineSuggestionFormat::Diff)
        .ends_with("```diff\n- log(email)\n+ log(id)\n```"));
    // A fence no backtick run of the change can close.
    assert_eq!(fence_for(&["a ``` b"]), "````");
    let report = ProductionReviewReport {
        sensitive_data: Some(ProductionReviewSensitiveDataJson {
            points: vec![point.clone()],
            ..ProductionReviewSensitiveDataJson::default()
        }),
        ..empty_report()
    };
    assert_eq!(suggested_points(&report).len(), 1);
    let body = compose(&input(&report));
    assert!(
        body.contains("**Sensitive data** · 1 leak fails this check"),
        "{body}"
    );
    assert!(
        body.contains("- **`src/a.ts` line 12** · Email address · **fails the check**"),
        "{body}"
    );
    assert!(body.contains("`oneuptime:not-sensitive`"));
    assert_eq!(
        compose_suggestions_body(&input(&report), 1, LineSuggestionFormat::Suggestion),
        "**Sensitive data** · OneUptime's production review suggests 1 change on the lines below, each one you can commit."
    );
    // A link-only repository posts none of the section.
    let mut link = input(&report);
    link.posting = ProductionReviewPosting::Link;
    assert!(sensitive_data_section(&link).is_empty());
}
