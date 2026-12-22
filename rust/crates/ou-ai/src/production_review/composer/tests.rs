//! Node's `ProductionReviewComposer.test.ts`, word for word where it pins words: one comment
//! per pull request, what production says first and the facts after, nothing of production on
//! a public repository's link, and every value from outside OneUptime kept as text.

use serde_json::json;

use super::*;
use crate::production_review::report::{
    ProductionReviewDataChange, ProductionReviewDataDashboardJson, ProductionReviewDataImpactJson,
    ProductionReviewDataProductJson, ProductionReviewDataServiceJson,
    ProductionReviewDataStagingCheckJson, ProductionReviewDataStagingJson,
    ProductionReviewDataTableJson, ProductionReviewDeployJson, ProductionReviewExceptionJson,
    ProductionReviewFrozenSloJson, ProductionReviewHotFunctionJson, ProductionReviewIncidentJson,
    ProductionReviewIncidentsJson, ProductionReviewOperationJson, ProductionReviewOperationMatch,
    ProductionReviewPointJson, ProductionReviewPullRequestClassification,
    ProductionReviewServiceJson, ProductionReviewSloBudgetJson,
    ProductionReviewSloFreezeCheckEnforcement, ProductionReviewSuspectCommitJson,
    ProductionReviewWhere,
};
use crate::production_review::sensitive_report::{
    ProductionReviewLeakHeldBeforeJson, ProductionReviewLeakProductionJson,
    ProductionReviewLeakStoreJson, ProductionReviewLeakTableColumnJson,
    ProductionReviewLeakTableJson, ProductionReviewSensitiveDataJson,
};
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

#[test]
fn covers_store_exposure_posting_helpers_and_data_descriptions() {
    assert!(store_exposure_sentence("Public").is_some_and(|s| s.contains("Anyone on the internet")));
    assert!(
        store_exposure_sentence("OtherAccounts").is_some_and(|s| s.contains("Accounts outside"))
    );
    assert!(store_exposure_sentence("InternetReachable")
        .is_some_and(|s| s.contains("accepts connections")));
    assert_eq!(store_exposure_sentence("Private"), None);

    let report = empty_report();
    let mut inp = input(&report);
    inp.sensitive_data_posting = Some(SensitiveDataPosting::DiffOnly);
    assert_eq!(
        sensitive_data_posting_of(&inp),
        SensitiveDataPosting::DiffOnly
    );
    inp.sensitive_data_posting = None;
    inp.posting = ProductionReviewPosting::Review;
    inp.is_public_repository = Some(true);
    assert_eq!(
        sensitive_data_posting_of(&inp),
        SensitiveDataPosting::DiffOnly
    );
    inp.is_public_repository = Some(false);
    assert_eq!(sensitive_data_posting_of(&inp), SensitiveDataPosting::Full);

    assert_eq!(slice_units("abcdef", 3), "abc");
    assert_eq!(slice_units("abc", 10), "abc");
    assert!(suggestion_diff(&ProductionReviewLeakSuggestionJson::default(), "  ").is_empty());
    assert!(
        compose_suggestions_body(&inp, 2, LineSuggestionFormat::Diff)
            .contains("suggests 2 changes on the lines below.")
    );
    assert!(suggestion_block(None, &[], LineSuggestionFormat::Diff).is_empty());

    assert_eq!(
        describe_data_use(&ProductionReviewDataServiceJson {
            column_query_count: Some(1),
            ..Default::default()
        }),
        "names the column in 1 query of the last day"
    );
    assert_eq!(
        describe_data_use(&ProductionReviewDataServiceJson {
            column_query_count: Some(5),
            ..Default::default()
        }),
        "names the column in 5 queries of the last day"
    );
    assert_eq!(
        describe_data_use(&ProductionReviewDataServiceJson {
            reads: true,
            writes: true,
            ..Default::default()
        }),
        "reads and writes it"
    );
    assert_eq!(
        describe_data_use(&ProductionReviewDataServiceJson {
            writes: true,
            ..Default::default()
        }),
        "writes it"
    );
    assert_eq!(
        describe_data_use(&ProductionReviewDataServiceJson::default()),
        "reads it"
    );

    for (change, expected) in [
        (ProductionReviewDataChange::DropTable, "Drops `orders`"),
        (
            ProductionReviewDataChange::RenameTable,
            "Renames `orders` to `orders_v2`",
        ),
        (
            ProductionReviewDataChange::DropColumn,
            "Drops column `total` of `orders`",
        ),
        (
            ProductionReviewDataChange::RenameColumn,
            "Renames column `total` of `orders` to `orders_v2`",
        ),
        (
            ProductionReviewDataChange::AlterColumn,
            "Changes the type of column `total` of `orders`",
        ),
        (
            ProductionReviewDataChange::ChangeModel,
            "Changes the dbt model that builds `orders`",
        ),
    ] {
        let impact = ProductionReviewDataImpactJson {
            data_asset_id: "a1".to_string(),
            table: "orders".to_string(),
            store_name: "pg".to_string(),
            change,
            column: Some("total".to_string()),
            new_name: Some("orders_v2".to_string()),
            path: "migrations/01.sql".to_string(),
            services: Vec::new(),
            downstream_tables: Vec::new(),
            downstream_count: 0,
            data_products: Vec::new(),
            dashboards: None,
            staging: None,
        };
        assert_eq!(describe_data_change(&impact).as_str(), expected);
    }

    let same_staging = ProductionReviewDataStagingJson {
        store_name: "pg-staging".to_string(),
        are_checks_run: true,
        ..Default::default()
    };
    assert_eq!(
        describe_staging(&same_staging).as_str(),
        "on staging (pg-staging) it looks the same"
    );
    let diff_staging = ProductionReviewDataStagingJson {
        store_name: "pg-staging".to_string(),
        staging_rows: Some(120.5),
        production_rows: Some(5000.0),
        column_differences: vec!["column `total` missing".to_string()],
        are_checks_run: false,
        checks: vec![
            ProductionReviewDataStagingCheckJson {
                name: "null-rate".to_string(),
                staging: Some(0.25),
                production: None,
                error: None,
            },
            ProductionReviewDataStagingCheckJson {
                name: "row-count".to_string(),
                staging: None,
                production: Some(10.0),
                error: Some("timeout".to_string()),
            },
        ],
    };
    let rendered = describe_staging(&diff_staging);
    assert!(rendered
        .as_str()
        .contains("120.5 rows there, 5000 in production"));
    assert!(rendered
        .as_str()
        .contains("check **null-rate** reads 0.25 there, nothing in production"));
    assert!(rendered
        .as_str()
        .contains("check **row-count** could not run there: timeout"));
    assert!(rendered.as_str().contains("its checks were not run"));
}

#[test]
fn covers_sensitive_data_full_production_and_table_knows_and_notes() {
    let full_leak =
        |key: &str, fails: bool, production: Option<ProductionReviewLeakProductionJson>| {
            ProductionReviewLeakJson {
                key: key.to_string(),
                path: "db/migrations/001.sql".to_string(),
                line: 7,
                is_whole_object: Some(true),
                fails_check: fails,
                text: "Adds email column.".to_string(),
                fix: "Encrypt the column.".to_string(),
                production,
                ..Default::default()
            }
        };

    let p1 = full_leak(
        "k1",
        false,
        Some(ProductionReviewLeakProductionJson {
            held_before: Some(vec![
                ProductionReviewLeakHeldBeforeJson {
                    service_id: "s1".to_string(),
                    service_name: "billing".to_string(),
                    store_kind: "Logs".to_string(),
                    location: "body.email".to_string(),
                    data_type_name: "Email".to_string(),
                    last_seen_at: "2026-10-22T09:00:00.000Z".to_string(),
                    ..Default::default()
                },
                ProductionReviewLeakHeldBeforeJson {
                    service_id: "s2".to_string(),
                    service_name: "api".to_string(),
                    store_kind: "Traces".to_string(),
                    location: "attr.ssn".to_string(),
                    data_type_name: String::new(),
                    last_seen_at: String::new(),
                    ..Default::default()
                },
            ]),
            masked_at_ingest_by: Some("scrub-pii".to_string()),
            store: Some(ProductionReviewLeakStoreJson {
                data_store_id: "ds1".to_string(),
                name: "prod-pg".to_string(),
                sensitivity: "Restricted".to_string(),
                data_type_names: vec!["Email".to_string(), "SSN".to_string()],
                exposure: Some("Public".to_string()),
                is_not_encrypted_at_rest: Some(true),
            }),
            table: Some(ProductionReviewLeakTableJson {
                name: "users".to_string(),
                data_type_names: vec!["Email".to_string()],
                same_data: vec![
                    ProductionReviewLeakTableColumnJson {
                        location: "users.email".to_string(),
                        data_type_name: "Email".to_string(),
                        last_seen_at: "2026-10-22T08:00:00.000Z".to_string(),
                    },
                    ProductionReviewLeakTableColumnJson {
                        location: "users.backup_email".to_string(),
                        data_type_name: String::new(),
                        last_seen_at: String::new(),
                    },
                ],
                other_store_count: 2,
            }),
        }),
    );

    let p2 = full_leak(
        "k2",
        false,
        Some(ProductionReviewLeakProductionJson {
            held_before: None,
            masked_at_ingest_by: Some(String::new()),
            store: Some(ProductionReviewLeakStoreJson {
                data_store_id: "ds2".to_string(),
                name: "analytics-db".to_string(),
                sensitivity: "Confidential".to_string(),
                data_type_names: Vec::new(),
                exposure: None,
                is_not_encrypted_at_rest: None,
            }),
            table: Some(ProductionReviewLeakTableJson {
                name: "events".to_string(),
                data_type_names: vec!["IP Address".to_string()],
                same_data: Vec::new(),
                other_store_count: 1,
            }),
        }),
    );

    let p3 = full_leak(
        "k3",
        false,
        Some(ProductionReviewLeakProductionJson {
            store: Some(ProductionReviewLeakStoreJson {
                name: "raw-bucket".to_string(),
                sensitivity: "Internal".to_string(),
                data_type_names: vec!["Token".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    let p4 = full_leak(
        "k4",
        false,
        Some(ProductionReviewLeakProductionJson {
            store: Some(ProductionReviewLeakStoreJson {
                name: "empty-bucket".to_string(),
                sensitivity: "Internal".to_string(),
                data_type_names: Vec::new(),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    let p5 = full_leak("k5", false, None);
    let p6 = full_leak("k6", false, None);

    let report = ProductionReviewReport {
        sensitive_data: Some(ProductionReviewSensitiveDataJson {
            points: vec![p1, p2, p3, p4, p5, p6],
            more_count: 2,
            dropped_count: 1,
            ..Default::default()
        }),
        ..empty_report()
    };
    let section = sensitive_data_section(&input(&report));
    let body = section.as_str();
    assert!(
        body.contains("6 leaks to look at before this merges"),
        "{body}"
    );
    assert!(body.contains("Whole object"), "{body}");
    assert!(body.contains("Production has held this before"), "{body}");
    assert!(body.contains("scrub rule **scrub-pii**"), "{body}");
    assert!(
        body.contains("Masked at ingest, but written by the code"),
        "{body}"
    );
    assert!(
        body.contains("Anyone on the internet can read that store"),
        "{body}"
    );
    assert!(body.contains(STORE_NOT_ENCRYPTED_SENTENCE), "{body}");
    assert!(
        body.contains("copies what the table already holds"),
        "{body}"
    );
    assert!(
        body.contains("2 more stores of the project hold a table of this name."),
        "{body}"
    );
    assert!(
        body.contains("Data Security found IP Address in its columns."),
        "{body}"
    );
    assert!(
        body.contains("1 more store of the project holds a table of this name."),
        "{body}"
    );
    assert!(
        body.contains("It is the store **raw-bucket**, which holds Internal data: Token."),
        "{body}"
    );
    assert!(
        body.contains("It is the store **empty-bucket**, which holds Internal data."),
        "{body}"
    );
    assert!(body.contains("And 3 more in OneUptime"), "{body}");
    assert!(
        body.contains("1 more point the rules found as no leak, and left it out."),
        "{body}"
    );

    // Dropped count > 1 uses plural "them".
    let report_plural = ProductionReviewReport {
        sensitive_data: Some(ProductionReviewSensitiveDataJson {
            points: vec![full_leak("k1", false, None)],
            dropped_count: 3,
            ..Default::default()
        }),
        ..empty_report()
    };
    assert!(sensitive_data_section(&input(&report_plural))
        .as_str()
        .contains("3 more points the rules found as no leak, and left them out."));
}

#[test]
fn covers_slo_freeze_burn_sections_check_outcomes_and_summaries() {
    let slo = |name: &str, with_details: bool| ProductionReviewFrozenSloJson {
        slo_id: "slo-1".to_string(),
        slo_name: name.to_string(),
        service_id: Some(CHECKOUT_SERVICE_ID.to_string()),
        service_name: with_details.then(|| "checkout-api".to_string()),
        deployments_allowed: false,
        policy_tier_name: with_details.then(|| "Strict".to_string()),
        error_budget_remaining_percentage: with_details.then_some(4.25),
        current_burn_rate: with_details.then_some(6.0),
        frozen_at: None,
    };

    // 1. Frozen + feature flagged + Failure enforcement (no production signal -> SLO-only review_body).
    let frozen_fail = ProductionReviewReport {
        slo_error_budget: Some(ProductionReviewSloBudgetJson {
            evaluated_slo_count: 2,
            deployments_allowed: false,
            is_frozen: true,
            is_burn_rate_elevated: true,
            is_burn_rate_critical: true,
            active_policy_tier_name: Some("Strict".to_string()),
            highest_burn_rate: Some(14.5),
            frozen_slos: vec![slo("Checkout Availability", true), slo("Bare SLO", false)],
            burning_slos: None,
            is_exempt_pull_request: false,
            exemption_classification: None,
            exemption_reason: None,
            flagged_as_feature_during_freeze: true,
            check_enforcement: Some(ProductionReviewSloFreezeCheckEnforcement::Failure),
            escalates_check: Some(true),
        }),
        ..empty_report()
    };
    assert_eq!(
        check_outcome(&frozen_fail),
        (
            CheckRunConclusion::Failure,
            check_titles::SLO_DEPLOY_FREEZE_FAILS
        )
    );
    let body = compose(&input(&frozen_fail));
    assert!(
        body.contains("**SLO error-budget deploy freeze** · deployments frozen · fails this check")
    );
    assert!(body.contains("tier **Strict**, 4.25% error budget remaining, burn rate 6x"));
    assert!(summarize(&frozen_fail, "pull request").contains("non-fix change flagged"));

    // Link body with frozen feature-flagged notice.
    let mut link = input(&frozen_fail);
    link.posting = ProductionReviewPosting::Link;
    assert!(compose(&link).contains("non-fix changes are flagged for review"));

    // 2. Frozen + feature flagged + ActionRequired & None enforcement.
    let mut frozen_ar = frozen_fail.clone();
    if let Some(b) = frozen_ar.slo_error_budget.as_mut() {
        b.check_enforcement = Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired);
    }
    assert!(compose(&input(&frozen_ar)).contains("· check requires action"));

    let mut frozen_warn = frozen_fail.clone();
    if let Some(b) = frozen_warn.slo_error_budget.as_mut() {
        b.escalates_check = Some(false);
        b.check_enforcement = Some(ProductionReviewSloFreezeCheckEnforcement::None);
    }
    assert_eq!(
        check_outcome(&frozen_warn),
        (
            CheckRunConclusion::Neutral,
            check_titles::SLO_DEPLOY_FREEZE_WARNING
        )
    );
    assert!(compose(&input(&frozen_warn)).contains("deployments frozen\n\nDeployments are frozen"));

    // 3. Frozen + exempt (Revert, SecurityFix, ReliabilityFix) with & without reason + link notice.
    for (classification, reason, expected_label) in [
        (
            Some(ProductionReviewPullRequestClassification::Revert),
            Some("reverts bad deploy"),
            "revert/rollback",
        ),
        (
            Some(ProductionReviewPullRequestClassification::SecurityFix),
            None,
            "security fix",
        ),
        (
            Some(ProductionReviewPullRequestClassification::ReliabilityFix),
            None,
            "reliability/fix",
        ),
    ] {
        let exempt = ProductionReviewReport {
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
                is_exempt_pull_request: true,
                exemption_classification: classification,
                exemption_reason: reason.map(str::to_string),
                flagged_as_feature_during_freeze: false,
                check_enforcement: None,
                escalates_check: None,
            }),
            ..empty_report()
        };
        assert_eq!(
            check_outcome(&exempt),
            (
                CheckRunConclusion::Neutral,
                check_titles::SLO_DEPLOY_FREEZE_EXEMPT
            )
        );
        let rendered = compose(&input(&exempt));
        assert!(
            rendered.contains(&format!("exempted ({expected_label})")),
            "{rendered}"
        );
        assert!(summarize(&exempt, "pull request").contains("exempted as reliability/fix change"));
        let mut link = input(&exempt);
        link.posting = ProductionReviewPosting::Link;
        assert!(compose(&link).contains("marked exempt as a reliability/fix change"));
    }

    // 4. Elevated & critical burn rate (not frozen), exempt and non-exempt.
    let burn_critical = ProductionReviewReport {
        slo_error_budget: Some(ProductionReviewSloBudgetJson {
            evaluated_slo_count: 1,
            deployments_allowed: true,
            is_frozen: false,
            is_burn_rate_elevated: true,
            is_burn_rate_critical: true,
            active_policy_tier_name: None,
            highest_burn_rate: Some(12.75),
            frozen_slos: Vec::new(),
            burning_slos: Some(vec![slo("Latency SLO", true)]),
            is_exempt_pull_request: true,
            exemption_classification: None,
            exemption_reason: None,
            flagged_as_feature_during_freeze: false,
            check_enforcement: None,
            escalates_check: None,
        }),
        ..empty_report()
    };
    assert_eq!(
        check_outcome(&burn_critical),
        (CheckRunConclusion::Neutral, check_titles::WORTH_A_LOOK)
    );
    let rendered = compose(&input(&burn_critical));
    assert!(rendered.contains("critical burn spike"), "{rendered}");
    assert!(rendered.contains("(up to 12.75x)"), "{rendered}");
    assert!(
        rendered.contains("classified as a reliability/fix change"),
        "{rendered}"
    );
    assert!(summarize(&burn_critical, "pull request").contains("elevated burn rate"));

    let mut burn_elevated = burn_critical.clone();
    if let Some(b) = burn_elevated.slo_error_budget.as_mut() {
        b.is_burn_rate_critical = false;
        b.is_exempt_pull_request = false;
        b.highest_burn_rate = None;
    }
    let rendered = compose(&input(&burn_elevated));
    assert!(rendered.contains("elevated burn"), "{rendered}");
    assert!(
        rendered.contains("Review risky feature changes carefully"),
        "{rendered}"
    );

    // 5. Sensitive data non-failing check outcome & summarize (alone vs with production).
    let non_failing_leak = ProductionReviewLeakJson {
        key: "k1".to_string(),
        path: "src/a.ts".to_string(),
        line: 4,
        text: "Logs token.".to_string(),
        fix: "Remove token.".to_string(),
        ..Default::default()
    };
    let leak_only = ProductionReviewReport {
        sensitive_data: Some(ProductionReviewSensitiveDataJson {
            points: vec![non_failing_leak.clone()],
            ..Default::default()
        }),
        ..empty_report()
    };
    assert_eq!(
        check_outcome(&leak_only),
        (CheckRunConclusion::Neutral, check_titles::SENSITIVE_DATA)
    );
    assert_eq!(
        summarize(&leak_only, "pull request"),
        "Sensitive data: 1 point to look at."
    );
    let leak_and_prod = ProductionReviewReport {
        sensitive_data: Some(ProductionReviewSensitiveDataJson {
            points: vec![ProductionReviewLeakJson {
                fails_check: true,
                ..non_failing_leak
            }],
            ..Default::default()
        }),
        ..full_report()
    };
    let mut leak_and_prod_warn = leak_and_prod.clone();
    if let Some(sd) = leak_and_prod_warn.sensitive_data.as_mut() {
        sd.points[0].fails_check = false;
    }
    assert_eq!(
        check_outcome(&leak_and_prod_warn),
        (
            CheckRunConclusion::Neutral,
            check_titles::SENSITIVE_DATA_AND_PRODUCTION
        )
    );
    assert!(summarize(&leak_and_prod, "pull request")
        .contains("Sensitive data: 1 point, 1 of which fails the check."));
}

#[test]
fn covers_all_sections_branches_for_lead_ops_commits_and_data_impact() {
    let svc = |id: &str, name: &str| ProductionReviewServiceJson {
        id: id.to_string(),
        name: name.to_string(),
        request_count: None,
        p99_ms: None,
    };
    let impact = |table: &str, with_dependents: bool| ProductionReviewDataImpactJson {
        data_asset_id: format!("da-{table}"),
        table: table.to_string(),
        store_name: "pg-main".to_string(),
        change: ProductionReviewDataChange::DropColumn,
        column: Some("legacy_col".to_string()),
        new_name: None,
        path: format!("migrations/{table}.sql"),
        services: if with_dependents {
            vec![
                ProductionReviewDataServiceJson {
                    name: "svc-1".to_string(),
                    reads: true,
                    writes: true,
                    ..Default::default()
                },
                ProductionReviewDataServiceJson {
                    name: "svc-2".to_string(),
                    reads: true,
                    ..Default::default()
                },
                ProductionReviewDataServiceJson {
                    name: "svc-3".to_string(),
                    writes: true,
                    ..Default::default()
                },
                ProductionReviewDataServiceJson {
                    name: "svc-4".to_string(),
                    reads: true,
                    ..Default::default()
                },
            ]
        } else {
            Vec::new()
        },
        downstream_tables: if with_dependents {
            vec![
                ProductionReviewDataTableJson {
                    data_asset_id: "d1".to_string(),
                    table: "fct_orders".to_string(),
                },
                ProductionReviewDataTableJson {
                    data_asset_id: "d2".to_string(),
                    table: "dim_orders".to_string(),
                },
                ProductionReviewDataTableJson {
                    data_asset_id: "d3".to_string(),
                    table: "mart_orders".to_string(),
                },
            ]
        } else {
            Vec::new()
        },
        downstream_count: if with_dependents { 4 } else { 0 },
        data_products: if with_dependents {
            vec![
                ProductionReviewDataProductJson {
                    data_product_id: "dp1".to_string(),
                    name: "Revenue".to_string(),
                    owner: Some("Finance".to_string()),
                },
                ProductionReviewDataProductJson {
                    data_product_id: "dp2".to_string(),
                    name: "Growth".to_string(),
                    owner: None,
                },
            ]
        } else {
            Vec::new()
        },
        dashboards: with_dependents.then(|| {
            vec![
                ProductionReviewDataDashboardJson {
                    data_dashboard_id: "b1".to_string(),
                    name: "Exec".to_string(),
                    tool: "Looker".to_string(),
                    url: None,
                },
                ProductionReviewDataDashboardJson {
                    data_dashboard_id: "b2".to_string(),
                    name: "Ops".to_string(),
                    tool: "Metabase".to_string(),
                    url: None,
                },
                ProductionReviewDataDashboardJson {
                    data_dashboard_id: "b3".to_string(),
                    name: "Sales".to_string(),
                    tool: "Tableau".to_string(),
                    url: None,
                },
                ProductionReviewDataDashboardJson {
                    data_dashboard_id: "b4".to_string(),
                    name: "Churn".to_string(),
                    tool: "Looker".to_string(),
                    url: None,
                },
            ]
        }),
        staging: with_dependents.then(|| ProductionReviewDataStagingJson {
            store_name: "pg-stage".to_string(),
            are_checks_run: true,
            ..Default::default()
        }),
    };

    let report = ProductionReviewReport {
        services: vec![
            svc("s1", "alpha"),
            svc("s2", "beta"),
            svc("s3", "gamma"),
            svc("s4", "delta"),
        ],
        exceptions: vec![ProductionReviewExceptionJson {
            line: None,
            function_name: None,
            where_: ProductionReviewWhere::ChangedFunction,
            is_new: false,
            is_unhandled: false,
            ..exception()
        }],
        operations: vec![
            ProductionReviewOperationJson {
                name: "op.code".to_string(),
                service_id: String::new(),
                service_name: "alpha".to_string(),
                path: Some("src/a.ts".to_string()),
                function_name: None,
                matched_by: ProductionReviewOperationMatch::CodeAttribute,
                request_count: 0,
                error_count: 0,
                p95_ms: 12.0,
            },
            ProductionReviewOperationJson {
                name: "op.fn".to_string(),
                service_id: "s1".to_string(),
                service_name: "alpha".to_string(),
                path: None,
                function_name: Some("charge".to_string()),
                matched_by: ProductionReviewOperationMatch::FunctionName,
                request_count: 100,
                error_count: 5,
                p95_ms: 20.0,
            },
        ],
        hot_functions: vec![ProductionReviewHotFunctionJson {
            function_name: "helper".to_string(),
            path: "src/h.ts".to_string(),
            service_id: "s1".to_string(),
            service_name: "alpha".to_string(),
            total_percent: 8.0,
            self_percent: 3.0,
            is_changed_function: false,
            profile_kind: "CPU time".to_string(),
        }],
        incidents: ProductionReviewIncidentsJson {
            total: 1,
            open: 1,
            items: vec![ProductionReviewIncidentJson {
                incident_id: OPEN_INCIDENT_ID.to_string(),
                label: "INC-99".to_string(),
                severity: None,
                state: Some("Investigating".to_string()),
                is_open: true,
                declared_at: "2026-10-22T09:00:00.000Z".to_string(),
                mentions: None,
            }],
        },
        suspect_deploys: vec![ProductionReviewDeployJson {
            service_id: "s1".to_string(),
            service_name: "alpha".to_string(),
            at: "2026-10-22T09:00:00.000Z".to_string(),
            version: None,
            impact: "p99 rose".to_string(),
        }],
        suspect_commits: Some(vec![
            ProductionReviewSuspectCommitJson {
                sha: "abcdef1234567890".to_string(),
                short_sha: "abcdef1".to_string(),
                subject: "Refactor billing".to_string(),
                author: "Ada".to_string(),
                author_login: Some("ada".to_string()),
                committed_at: None,
                pull_request_numbers: vec![42, 43],
                best_precision: "exact-hunk-line".to_string(),
                matched_files: vec!["src/billing/charge.ts".to_string()],
                reasons: vec![
                    "touched changed line".to_string(),
                    "recent commit".to_string(),
                ],
            },
            ProductionReviewSuspectCommitJson {
                sha: "1234567890abcdef".to_string(),
                short_sha: "1234567".to_string(),
                subject: "Minor tweak".to_string(),
                author: "Bob".to_string(),
                author_login: None,
                committed_at: None,
                pull_request_numbers: Vec::new(),
                best_precision: "same-file".to_string(),
                matched_files: vec!["src/billing/charge.ts".to_string()],
                reasons: Vec::new(),
            },
        ]),
        data_impact: Some(vec![
            impact("orders", true),
            impact("empty_tbl", false),
            impact("t3", false),
            impact("t4", false),
            impact("t5", false),
            impact("t6", false),
        ]),
        ..empty_report()
    };

    let body = compose(&input(&report));
    assert!(
        body.contains("**alpha**, **beta**, **gamma** and 1 more service."),
        "{body}"
    );
    assert!(body.contains("a function this changes"), "{body}");
    assert!(
        body.contains("its spans name a file this changes"),
        "{body}"
    );
    assert!(
        body.contains("named after a function this changes"),
        "{body}"
    );
    assert!(
        body.contains(
            "`helper()` in `src/h.ts` takes 8% of alpha's CPU time (3% in its own code)."
        ),
        "{body}"
    );
    assert!(
        body.contains("alpha's deploy 1 h ago is a suspect: p99 rose"),
        "{body}"
    );
    assert!(
        body.contains(
            "`abcdef1` (#42, #43) by Ada: Refactor billing — touched changed line; recent commit."
        ),
        "{body}"
    );
    assert!(body.contains("`1234567` by Bob: Minor tweak."), "{body}");
    assert!(body.contains("used by **svc-1** (reads and writes it), **svc-2** (reads it), **svc-3** (writes it) and 1 more service"), "{body}");
    assert!(
        body.contains(
            "4 tables are built from it (`fct_orders`, `dim_orders` and `mart_orders`, …)"
        ),
        "{body}"
    );
    assert!(body.contains("shown on dashboards **Exec** (Looker), **Ops** (Metabase), **Sales** (Tableau) and 1 more"), "{body}");
    assert!(
        body.contains("part of data products **Revenue** (owned by Finance) and **Growth**"),
        "{body}"
    );
    assert!(
        body.contains("nothing OneUptime sees depends on it yet"),
        "{body}"
    );
    assert!(body.contains("And 1 more table in OneUptime"), "{body}");
    assert!(summarize(&report, "pull request").contains("6 watched tables changed"));

    // GitLab merge request uses `!42` in suspect commits, and single dashboard/product singular wording.
    let single_impact = ProductionReviewReport {
        services: Vec::new(),
        suspect_commits: report.suspect_commits.clone(),
        data_impact: Some(vec![ProductionReviewDataImpactJson {
            dashboards: Some(vec![ProductionReviewDataDashboardJson {
                data_dashboard_id: "b1".to_string(),
                name: "Exec".to_string(),
                tool: "Looker".to_string(),
                url: None,
            }]),
            data_products: vec![ProductionReviewDataProductJson {
                data_product_id: "dp1".to_string(),
                name: "Revenue".to_string(),
                owner: None,
            }],
            ..impact("single_tbl", false)
        }]),
        ..empty_report()
    };
    let mut gitlab = input(&single_impact);
    gitlab.pull_request_term = "merge request";
    let gl_body = compose(&gitlab);
    assert!(gl_body.contains("`abcdef1` (!42, !43)"), "{gl_body}");
    assert!(
        gl_body.contains("shown on dashboard **Exec** (Looker)"),
        "{gl_body}"
    );
    assert!(
        gl_body.contains("part of data product **Revenue**"),
        "{gl_body}"
    );
}
