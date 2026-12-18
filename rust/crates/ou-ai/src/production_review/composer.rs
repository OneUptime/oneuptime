//! The production review comment, as GitHub, GitLab, Forgejo and Gitea show it (Node's
//! `ProductionReviewComposer`).
//!
//! Their markdown is GitHub's for all this comment uses - headings, bold, code spans, links,
//! tables, `<sub>` - and each names a pull request its own way (a GitLab merge request), which
//! the comment says as its host does. One comment per pull request, edited in place on every
//! review: what production says about this change first, the facts it comes from after, and
//! nothing when there is nothing to say. Pure string building.
//!
//! Every value in it that OneUptime did not write - a service's name, an exception's type, an
//! operation's name, a function, a path, a version, OneUptime AI's words - is placed with
//! `FeedMarkdown`'s templates, escaped for where it sits, and has every "@" broken by an
//! invisible word joiner first ([`text::github_safe_text`]): a mention notifies whoever it
//! names. A web address in any of them is broken the same way, so it shows as text and is no
//! link, and in a table row a "|" is shown as a broken bar.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_code_host::github::app::check_runs::CheckRunConclusion;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};

use super::host::LineSuggestionFormat;
use super::limits::PRODUCTION_REVIEW_WINDOWS;
use super::report::{
    has_production_signal, has_signal, has_slo_budget_signal, notable_incidents, short_sha,
    ProductionReviewDataChange, ProductionReviewDataImpactJson, ProductionReviewDataServiceJson,
    ProductionReviewDataStagingJson, ProductionReviewExceptionJson, ProductionReviewFrozenSloJson,
    ProductionReviewOperationJson, ProductionReviewOperationMatch, ProductionReviewPosting,
    ProductionReviewPullRequestClassification, ProductionReviewReport, ProductionReviewSection,
    ProductionReviewSloFreezeCheckEnforcement, ProductionReviewWhere, SensitiveDataPosting,
};
use super::sensitive_report::{
    failing_points, fails_check, points, ProductionReviewLeakJson,
    ProductionReviewLeakProductionJson, ProductionReviewLeakStoreJson,
    ProductionReviewLeakSuggestionJson, ProductionReviewLeakTableJson, SENSITIVE_DATA_LIMITS,
};
use text::{
    format_age, format_count, format_duration, format_percent, github_safe_ai_text,
    github_safe_cell, github_safe_text, plural, with_article, without_trailing_slashes,
};

pub mod text;

/// The hidden line every production review comment starts with
/// (`PRODUCTION_REVIEW_COMMENT_MARKER`).
pub const PRODUCTION_REVIEW_COMMENT_MARKER: &str = "<!-- oneuptime-production-review -->";

/// How many of each part the comment lists; the rest are in OneUptime (`MAX_LISTED_IN_COMMENT`).
pub const MAX_LISTED_IN_COMMENT: usize = 5;

/// What a migration's new column inherits of a store reached from outside
/// (`STORE_EXPOSURE_SENTENCES`), by the store's `DataStoreExposure`.
pub fn store_exposure_sentence(exposure: &str) -> Option<&'static str> {
    match exposure {
        "Public" => Some(
            "Anyone on the internet can read that store, so they could read the new column too.",
        ),
        "OtherAccounts" => Some(
            "Accounts outside yours can reach that store, so they could reach the new column too.",
        ),
        "InternetReachable" => Some(
            "That store accepts connections from the internet, and the new column would be in it.",
        ),
        _ => None,
    }
}

/// `STORE_NOT_ENCRYPTED_SENTENCE`.
pub const STORE_NOT_ENCRYPTED_SENTENCE: &str =
    "That store is not encrypted at rest, so the new column would not be either.";

/// The titles a review's check run has (`PRODUCTION_REVIEW_CHECK_TITLES`).
pub mod check_titles {
    pub const WORTH_A_LOOK: &str = "Something in production is worth a look";
    pub const NOTHING_FOUND: &str = "Nothing in production runs through these changes";
    pub const SENSITIVE_DATA_FAILS: &str = "Sensitive data in these changes fails this check";
    pub const SENSITIVE_DATA: &str = "Sensitive data in these changes is worth a look";
    pub const SENSITIVE_DATA_AND_PRODUCTION: &str =
        "Sensitive data in these changes, and production, are worth a look";
    /// A commit status's description on GitLab, Forgejo and Gitea.
    pub const NO_LEAK_FAILS: &str = "No leak of sensitive data in these changes fails this check";
    pub const SLO_DEPLOY_FREEZE_ACTION_REQUIRED: &str =
        "SLO error-budget deploy freeze active — review required before merging";
    pub const SLO_DEPLOY_FREEZE_FAILS: &str =
        "SLO error-budget deploy freeze blocks non-fix changes";
    pub const SLO_DEPLOY_FREEZE_WARNING: &str =
        "SLO error-budget deploy freeze active for linked services";
    pub const SLO_DEPLOY_FREEZE_EXEMPT: &str =
        "SLO error-budget deploy freeze active (reliability/fix change exempted)";
}

/// What the comment is written from (`ProductionReviewCommentInput`).
#[derive(Debug, Clone)]
pub struct CommentInput<'a> {
    pub report: &'a ProductionReviewReport,
    /// What the comment shows: the review, or a link to it.
    pub posting: ProductionReviewPosting,
    /// The review's page in Code.
    pub review_url: String,
    /// The Dashboard's address, and the project's id, for links into OneUptime.
    pub dashboard_url: String,
    pub project_id: String,
    /// The product's name, as a licence may rename it.
    pub product_name: String,
    /// The command that asks for a review on the host, for the footer to suggest.
    pub review_command: Option<String>,
    /// Whether the pull request's next push is reviewed on its own.
    pub updates_on_push: bool,
    pub is_public_repository: Option<bool>,
    /// The host's word for a pull request.
    pub pull_request_term: &'static str,
    /// A host OneUptime reads no commands from: the footer says to press Review again.
    pub asks_again_in_product: bool,
    /// What the comment shows of the Sensitive data section; none: worked out from `posting`.
    pub sensitive_data_posting: Option<SensitiveDataPosting>,
}

/// What a review's GitHub check run says (`ProductionReviewCheckRunText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRunText {
    pub conclusion: CheckRunConclusion,
    pub title: String,
    pub summary: String,
}

/// `mdText` of `literals` and `values`.
fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

/// Text placed in a template, escaped for where it sits.
fn t(text: &str) -> MarkdownArg<'_> {
    MarkdownArg::Text(text)
}

/// Markdown placed in a template as it is.
fn m(markdown: &MarkdownText) -> MarkdownArg<'_> {
    MarkdownArg::Markdown(markdown)
}

fn empty() -> MarkdownText {
    FeedMarkdown::as_markdown("")
}

/// `FeedMarkdown.join(parts, separator)` of the parts that say something.
fn join_said(parts: &[MarkdownText], separator: &str) -> MarkdownText {
    let said: Vec<MarkdownArg<'_>> = parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(MarkdownArg::Markdown)
        .collect();
    FeedMarkdown::join(&said, separator)
}

/// `FeedMarkdown.join(parts, separator)`.
fn join(parts: &[MarkdownText], separator: &str) -> MarkdownText {
    let all: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&all, separator)
}

fn bullet_list(items: &[MarkdownText]) -> MarkdownText {
    let all: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::bullet_list(&all, None)
}

/// "a, b and c" of pieces already Markdown (`listing`).
fn listing(items: &[MarkdownText]) -> MarkdownText {
    match items {
        [] => empty(),
        [only] => only.clone(),
        [rest @ .., last] => {
            let head = join(rest, ", ");
            md(&["", " and ", ""], &[m(&head), m(last)])
        }
    }
}

/// The review's time.
fn reviewed_at(report: &ProductionReviewReport) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(&report.reviewed_at)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

/// `getSensitiveDataPostingOf`: what the comment shows of a review's Sensitive data section, as
/// its input says - or, when it says nothing, as `posting` and the repository's visibility say.
pub fn sensitive_data_posting_of(input: &CommentInput<'_>) -> SensitiveDataPosting {
    if let Some(posting) = input.sensitive_data_posting {
        return posting;
    }
    if input.posting == ProductionReviewPosting::Link {
        return SensitiveDataPosting::None;
    }
    if input.is_public_repository == Some(false) {
        SensitiveDataPosting::Full
    } else {
        SensitiveDataPosting::DiffOnly
    }
}

/// A fence no backtick run of `lines` can close: three backticks, or more (`fenceFor`).
pub fn fence_for<S: AsRef<str>>(lines: &[S]) -> String {
    let mut longest = 0;
    for line in lines {
        let mut run = 0;
        for character in line.as_ref().chars() {
            run = if character == '`' { run + 1 } else { 0 };
            longest = longest.max(run);
        }
    }
    "`".repeat((longest + 1).max(3))
}

/// `line.slice(0, max)` in UTF-16 code units, never splitting a character.
fn slice_units(line: &str, max: usize) -> String {
    let mut taken = 0;
    for (index, character) in line.char_indices() {
        taken += character.len_utf16();
        if taken > max {
            return line[..index].to_string();
        }
    }
    line.to_string()
}

/// A suggested change as a diff block, indented under a list item (`suggestionDiff`): each line
/// as the change has it, minus, and as it would be, plus. Code is shown as written: a fence is
/// where nothing in it is read as Markdown, a mention or a link.
pub fn suggestion_diff(suggestion: &ProductionReviewLeakSuggestionJson, indent: &str) -> String {
    let lines: Vec<String> = suggestion
        .original
        .iter()
        .map(|line| format!("- {line}"))
        .chain(
            suggestion
                .replacement
                .iter()
                .map(|line| format!("+ {line}")),
        )
        .map(|line| slice_units(&line, SENSITIVE_DATA_LIMITS.max_suggestion_line_length + 2))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let fence = fence_for(&lines);
    std::iter::once(format!("{fence}diff"))
        .chain(lines)
        .chain(std::iter::once(fence))
        .map(|line| format!("{indent}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// How a service uses a table: the column in its queries, or reads and writes
/// (`describeDataUse`).
pub fn describe_data_use(service: &ProductionReviewDataServiceJson) -> String {
    if let Some(count) = service.column_query_count.filter(|count| *count > 0) {
        return format!(
            "names the column in {} of the last day",
            plural(count, "query", "queries")
        );
    }
    match (service.reads, service.writes) {
        (true, true) => "reads and writes it",
        (_, true) => "writes it",
        _ => "reads it",
    }
    .to_string()
}

/// What a change does to its table, in words (`describeDataChangeMarkdown`): "Drops column
/// `total` of `public.orders`".
pub fn describe_data_change(impact: &ProductionReviewDataImpactJson) -> MarkdownText {
    let table = FeedMarkdown::code(&github_safe_text(Some(&impact.table), 120));
    let column = FeedMarkdown::code(&github_safe_text(impact.column.as_deref(), 120));
    let new_name = FeedMarkdown::code(&github_safe_text(impact.new_name.as_deref(), 120));
    match impact.change {
        ProductionReviewDataChange::DropTable => md(&["Drops ", ""], &[m(&table)]),
        ProductionReviewDataChange::RenameTable => {
            md(&["Renames ", " to ", ""], &[m(&table), m(&new_name)])
        }
        ProductionReviewDataChange::DropColumn => {
            md(&["Drops column ", " of ", ""], &[m(&column), m(&table)])
        }
        ProductionReviewDataChange::RenameColumn => md(
            &["Renames column ", " of ", " to ", ""],
            &[m(&column), m(&table), m(&new_name)],
        ),
        ProductionReviewDataChange::AlterColumn => md(
            &["Changes the type of column ", " of ", ""],
            &[m(&column), m(&table)],
        ),
        ProductionReviewDataChange::ChangeModel => {
            md(&["Changes the dbt model that builds ", ""], &[m(&table)])
        }
    }
}

/// A count a staging read gave, or "nothing" (`String(value)` of a number, JavaScript's).
fn js_number_text(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// How a table's copy on staging differs (`describeStagingMarkdown`).
pub fn describe_staging(staging: &ProductionReviewDataStagingJson) -> MarkdownText {
    let mut parts: Vec<MarkdownText> = Vec::new();
    if let (Some(staging_rows), Some(production_rows)) =
        (staging.staging_rows, staging.production_rows)
    {
        let (there, here) = (
            js_number_text(staging_rows),
            js_number_text(production_rows),
        );
        parts.push(md(
            &["", " rows there, ", " in production"],
            &[t(&there), t(&here)],
        ));
    }
    for difference in staging.column_differences.iter().take(3) {
        let difference = github_safe_text(Some(difference), 160);
        parts.push(md(&["", ""], &[t(&difference)]));
    }
    for check in staging.checks.iter().take(3) {
        let name = github_safe_text(Some(&check.name), 80);
        parts.push(match &check.error {
            Some(error) if !error.is_empty() => {
                let error = github_safe_text(Some(error), 160);
                md(
                    &["check **", "** could not run there: ", ""],
                    &[t(&name), t(&error)],
                )
            }
            _ => {
                let there = check
                    .staging
                    .map_or_else(|| "nothing".to_string(), js_number_text);
                let here = check
                    .production
                    .map_or_else(|| "nothing".to_string(), js_number_text);
                md(
                    &["check **", "** reads ", " there, ", " in production"],
                    &[t(&name), t(&there), t(&here)],
                )
            }
        });
    }
    if !staging.are_checks_run {
        parts.push(md(
            &["its checks were not run, as only a probe can reach it"],
            &[],
        ));
    }
    let store = github_safe_text(Some(&staging.store_name), 80);
    if parts.is_empty() {
        md(&["on staging (", ") it looks the same"], &[t(&store)])
    } else {
        let joined = join(&parts, ", ");
        md(&["on staging (", "), ", ""], &[t(&store), m(&joined)])
    }
}

/// The comment (`compose`): the hidden marker, the heading, the Sensitive data section, then
/// the review or the link to it, then a footer that says what was read and when.
pub fn compose(input: &CommentInput<'_>) -> String {
    let parts = [
        heading(input),
        sensitive_data_section(input),
        if input.posting == ProductionReviewPosting::Link {
            link_body(input)
        } else {
            review_body(input)
        },
        footer(input),
    ];
    std::iter::once(PRODUCTION_REVIEW_COMMENT_MARKER.to_string())
        .chain(
            parts
                .iter()
                .filter(|part| !part.is_empty())
                .map(|part| part.as_str().to_string()),
        )
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The review as its GitHub check run says it (`composeCheckRun`): what it concluded, a title
/// that says only whether production has something to say, and as its summary the comment's
/// body and footer - not its marker, nor its heading.
pub fn compose_check_run(input: &CommentInput<'_>) -> CheckRunText {
    let parts = [
        sensitive_data_section(input),
        if input.posting == ProductionReviewPosting::Link {
            link_body(input)
        } else {
            review_body(input)
        },
        footer(input),
    ];
    let summary = parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(|part| part.as_str().to_string())
        .collect::<Vec<_>>()
        .join("\n\n");
    let (conclusion, title) = check_outcome(input.report);
    CheckRunText {
        conclusion,
        title: title.to_string(),
        summary,
    }
}

/// `getSloFreezeCheckEscalation`: a feature change during a freeze the repository or the pull
/// request opted the check in to fail on, or to ask action for.
fn slo_freeze_check_escalation(
    report: &ProductionReviewReport,
) -> Option<(CheckRunConclusion, &'static str)> {
    let budget = report.slo_error_budget.as_ref()?;
    if budget.escalates_check != Some(true) || !budget.flagged_as_feature_during_freeze {
        return None;
    }
    match budget.check_enforcement {
        Some(ProductionReviewSloFreezeCheckEnforcement::Failure) => Some((
            CheckRunConclusion::Failure,
            check_titles::SLO_DEPLOY_FREEZE_FAILS,
        )),
        Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired) => Some((
            CheckRunConclusion::ActionRequired,
            check_titles::SLO_DEPLOY_FREEZE_ACTION_REQUIRED,
        )),
        _ => None,
    }
}

/// What a review's check concludes, and its title (`checkOutcome`): failure only when a point
/// of the Sensitive data section fails it - the repository asked - or a feature change during
/// an SLO freeze the repository fails on; neutral when the review says something, success when
/// it says nothing - and neutral when the Sensitive data section could not be read.
pub fn check_outcome(report: &ProductionReviewReport) -> (CheckRunConclusion, &'static str) {
    let has_production = has_production_signal(report);
    let has_sensitive_data = !points(report.sensitive_data.as_ref()).is_empty();
    let has_slo_budget = has_slo_budget_signal(report);
    if fails_check(report.sensitive_data.as_ref()) {
        return (
            CheckRunConclusion::Failure,
            check_titles::SENSITIVE_DATA_FAILS,
        );
    }
    if let Some(escalation) = slo_freeze_check_escalation(report) {
        return escalation;
    }
    if has_sensitive_data {
        return (
            CheckRunConclusion::Neutral,
            if has_production || has_slo_budget {
                check_titles::SENSITIVE_DATA_AND_PRODUCTION
            } else {
                check_titles::SENSITIVE_DATA
            },
        );
    }
    if let Some(budget) = report
        .slo_error_budget
        .as_ref()
        .filter(|budget| budget.is_frozen)
    {
        return (
            CheckRunConclusion::Neutral,
            if budget.flagged_as_feature_during_freeze {
                check_titles::SLO_DEPLOY_FREEZE_WARNING
            } else {
                check_titles::SLO_DEPLOY_FREEZE_EXEMPT
            },
        );
    }
    if has_production || has_slo_budget {
        return (CheckRunConclusion::Neutral, check_titles::WORTH_A_LOOK);
    }
    // A section that could not be read this time is no answer a check should pass on.
    (
        if report
            .unread_sections
            .contains(&ProductionReviewSection::SensitiveData)
        {
            CheckRunConclusion::Neutral
        } else {
            CheckRunConclusion::Success
        },
        check_titles::NOTHING_FOUND,
    )
}

/// One plain sentence of what the review found (`summarize`): the outcome's summary.
pub fn summarize(report: &ProductionReviewReport, term: &str) -> String {
    if !has_signal(report) {
        return format!("Nothing in production runs through this {term}'s changes.");
    }
    let leaks = points(report.sensitive_data.as_ref()).len() as u64;
    let failing = failing_points(report.sensitive_data.as_ref()).len() as u64;
    let leak_sentence = if leaks == 0 {
        String::new()
    } else if failing > 0 {
        format!(
            "Sensitive data: {}, {} the check.",
            plural(leaks, "point", "points"),
            plural(failing, "of which fails", "of which fail")
        )
    } else {
        format!(
            "Sensitive data: {} to look at.",
            plural(leaks, "point", "points")
        )
    };
    let budget = report.slo_error_budget.as_ref();
    let slo_sentence = if !has_slo_budget_signal(report) {
        ""
    } else if budget.is_some_and(|budget| budget.flagged_as_feature_during_freeze) {
        "SLO error budget: deployments are frozen for linked services (non-fix change flagged)."
    } else if budget.is_some_and(|budget| budget.is_frozen) {
        "SLO error budget: deployments are frozen for linked services (exempted as reliability/fix change)."
    } else {
        "SLO error budget: elevated burn rate on linked services."
    };
    let sentences = |sentences: &[&str]| {
        sentences
            .iter()
            .filter(|sentence| !sentence.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
    };
    if !has_production_signal(report) {
        return sentences(&[slo_sentence, &leak_sentence]);
    }
    let mut found: Vec<String> = Vec::new();
    let mut count = |count: usize, one: &str, many: &str| {
        if count > 0 {
            found.push(plural(count as u64, one, many));
        }
    };
    count(report.exceptions.len(), "exception", "exceptions");
    count(report.operations.len(), "operation", "operations");
    count(report.hot_functions.len(), "hot function", "hot functions");
    count(
        notable_incidents(&report.incidents).len(),
        "incident",
        "incidents",
    );
    count(
        report.suspect_deploys.len(),
        "suspect deploy",
        "suspect deploys",
    );
    count(
        report.data_impact.as_ref().map_or(0, Vec::len),
        "watched table changed",
        "watched tables changed",
    );
    let last = found.pop().unwrap_or_default();
    let production_sentence = format!(
        "Production review: {} in or around the changed code.",
        if found.is_empty() {
            last
        } else {
            format!("{} and {last}", found.join(", "))
        }
    );
    sentences(&[&production_sentence, slo_sentence, &leak_sentence])
}

fn heading(input: &CommentInput<'_>) -> MarkdownText {
    let product = github_safe_text(Some(&input.product_name), 60);
    md(&["### 🔭 Production review by ", ""], &[t(&product)])
}

/// The Sensitive data section (`sensitiveDataSection`): what the change writes to telemetry,
/// does to a store or adds a column for, read from the diff - first, as it is what the author
/// can fix before anything merges. Nothing when nothing was found, or the comment shows none.
pub fn sensitive_data_section(input: &CommentInput<'_>) -> MarkdownText {
    let posting = sensitive_data_posting_of(input);
    let section = input.report.sensitive_data.as_ref();
    let all = points(section);
    if posting == SensitiveDataPosting::None || all.is_empty() {
        return empty();
    }
    let is_full = posting == SensitiveDataPosting::Full;
    let failing = failing_points(section).len() as u64;
    let now = reviewed_at(input.report);
    let listed = &all[..all.len().min(SENSITIVE_DATA_LIMITS.max_points_in_comment)];
    let title = if failing > 0 {
        let count = plural(failing, "leak fails", "leaks fail");
        md(&["**Sensitive data** · ", " this check"], &[t(&count)])
    } else {
        let count = plural(all.len() as u64, "leak", "leaks");
        md(
            &["**Sensitive data** · ", " to look at before this merges"],
            &[t(&count)],
        )
    };
    let items: Vec<MarkdownText> = listed
        .iter()
        .map(|point| sensitive_data_point(point, is_full, now))
        .collect();
    let mut notes: Vec<MarkdownText> = Vec::new();
    let not_shown =
        (all.len() - listed.len()) as u64 + section.map_or(0, |section| section.more_count);
    let product = github_safe_text(Some(&input.product_name), 60);
    if not_shown > 0 {
        let label = format!("And {} in {product}", plural(not_shown, "more", "more"));
        let link = FeedMarkdown::link(t(&label), &input.review_url);
        notes.push(md(&["", "."], &[m(&link)]));
    }
    let dropped = section.map_or(0, |section| section.dropped_count);
    if dropped > 0 {
        let count = plural(
            dropped,
            "more point the rules found",
            "more points the rules found",
        );
        notes.push(md(
            &[
                "<sub>",
                " AI read ",
                " as no leak, and left ",
                " out.</sub>",
            ],
            &[
                t(&product),
                t(&count),
                t(if dropped == 1 { "it" } else { "them" }),
            ],
        ));
    }
    if failing > 0 {
        let marker = FeedMarkdown::code("oneuptime:not-sensitive");
        notes.push(md(
            &[
                "<sub>No leak after all? Write ",
                " on its line, or in a comment on the line above it, and say why in the review.</sub>",
            ],
            &[m(&marker)],
        ));
    }
    let items = join(&items, "\n\n");
    let mut parts = vec![title, items];
    parts.extend(notes);
    join(&parts, "\n\n")
}

/// The points whose suggested change can go on their line, as a host's suggestion
/// (`getSuggestedPoints`): a change to one line, in the order the section lists them, as many
/// as the comment lists.
pub fn suggested_points(report: &ProductionReviewReport) -> Vec<&ProductionReviewLeakJson> {
    points(report.sensitive_data.as_ref())
        .iter()
        .take(SENSITIVE_DATA_LIMITS.max_points_in_comment)
        .filter(|point| {
            point.suggestion.as_ref().is_some_and(|suggestion| {
                suggestion.start_line == suggestion.end_line && suggestion.end_line > 0
            })
        })
        .collect()
}

/// The review the suggestions are posted in (`composeSuggestionsBody`).
pub fn compose_suggestions_body(
    input: &CommentInput<'_>,
    count: u64,
    format: LineSuggestionFormat,
) -> String {
    let product = github_safe_text(Some(&input.product_name), 60);
    let changes = plural(count, "change", "changes");
    if format == LineSuggestionFormat::Diff {
        md(
            &[
                "**Sensitive data** · ",
                "'s production review suggests ",
                " on the lines below.",
            ],
            &[t(&product), t(&changes)],
        )
    } else {
        md(
            &[
                "**Sensitive data** · ",
                "'s production review suggests ",
                " on the lines below, each one you can commit.",
            ],
            &[t(&product), t(&changes)],
        )
    }
    .into_string()
}

/// One point's suggestion, on its line (`composeSuggestion`): what it is, what it does, the fix
/// and the change - a block in the host's own syntax, or the change as a diff. Only what the
/// diff shows.
pub fn compose_suggestion(
    point: &ProductionReviewLeakJson,
    format: LineSuggestionFormat,
) -> String {
    let replacement: Vec<String> = point
        .suggestion
        .as_ref()
        .map(|suggestion| {
            suggestion
                .replacement
                .iter()
                .map(|line| slice_units(line, SENSITIVE_DATA_LIMITS.max_suggestion_line_length))
                .collect()
        })
        .unwrap_or_default();
    let what = point
        .data_type_names
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let mut facts = vec![md(&["**Sensitive data**"], &[])];
    if !what.is_empty() {
        let what = github_safe_text(Some(&what), 120);
        facts.push(md(&["", ""], &[t(&what)]));
    }
    if point.fails_check {
        facts.push(md(&["fails the check"], &[]));
    }
    let header = join(&facts, " · ");
    let text = FeedMarkdown::text_with_code(&github_safe_ai_text(
        Some(&point.text),
        SENSITIVE_DATA_LIMITS.max_text_length,
    ));
    let fix = FeedMarkdown::text_with_code(&github_safe_ai_text(
        Some(&point.fix),
        SENSITIVE_DATA_LIMITS.max_fix_length,
    ));
    let fix = md(&["Fix: ", ""], &[m(&fix)]);
    [
        header.into_string(),
        text.into_string(),
        fix.into_string(),
        suggestion_block(point.suggestion.as_ref(), &replacement, format),
    ]
    .join("\n\n")
}

/// The change itself, as the host reads it (`suggestionBlock`).
fn suggestion_block(
    suggestion: Option<&ProductionReviewLeakSuggestionJson>,
    replacement: &[String],
    format: LineSuggestionFormat,
) -> String {
    if format == LineSuggestionFormat::Diff {
        return suggestion.map_or_else(String::new, |suggestion| suggestion_diff(suggestion, ""));
    }
    let fence = fence_for(replacement);
    let info = if format == LineSuggestionFormat::GitLabSuggestion {
        "suggestion:-0+0"
    } else {
        "suggestion"
    };
    std::iter::once(format!("{fence}{info}"))
        .chain(replacement.iter().cloned())
        .chain(std::iter::once(fence))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One point of the Sensitive data section, as a list item (`sensitiveDataPoint`).
fn sensitive_data_point(
    point: &ProductionReviewLeakJson,
    is_full: bool,
    now: DateTime<Utc>,
) -> MarkdownText {
    let what = if !point.data_type_names.is_empty() {
        point
            .data_type_names
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    } else if point.is_whole_object == Some(true) {
        "Whole object".to_string()
    } else {
        String::new()
    };
    let path = FeedMarkdown::code(&github_safe_text(Some(&point.path), 200));
    let line = point.line.to_string();
    let mut facts = vec![md(&["**", " line ", "**"], &[m(&path), t(&line)])];
    if !what.is_empty() {
        let what = github_safe_text(Some(&what), 120);
        facts.push(md(&["", ""], &[t(&what)]));
    }
    if point.fails_check {
        facts.push(md(&["**fails the check**"], &[]));
    }
    let mut lines = vec![
        join(&facts, " · "),
        FeedMarkdown::text_with_code(&github_safe_ai_text(
            Some(&point.text),
            SENSITIVE_DATA_LIMITS.max_text_length,
        )),
    ];
    if is_full {
        if let Some(production) = &point.production {
            let known = production_knows(production, now);
            if !known.is_empty() {
                lines.push(known);
            }
        }
    }
    let fix = FeedMarkdown::text_with_code(&github_safe_ai_text(
        Some(&point.fix),
        SENSITIVE_DATA_LIMITS.max_fix_length,
    ));
    lines.push(md(&["Fix: ", ""], &[m(&fix)]));
    // One list item: its lines under its bullet, each placed as written.
    let joined = join(&lines, "\n  ");
    let item = md(&["- ", ""], &[m(&joined)]);
    let diff = point
        .suggestion
        .as_ref()
        .map_or_else(String::new, |suggestion| suggestion_diff(suggestion, "  "));
    if diff.is_empty() {
        item
    } else {
        // The suggested change's diff block, fenced where it was built.
        let block = FeedMarkdown::as_markdown(&diff);
        md(&["", "\n\n", ""], &[m(&item), m(&block)])
    }
}

/// What production knows of a point, in a sentence or two (`productionKnows`).
fn production_knows(
    production: &ProductionReviewLeakProductionJson,
    now: DateTime<Utc>,
) -> MarkdownText {
    let mut parts: Vec<MarkdownText> = Vec::new();
    let held = production.held_before.as_deref().unwrap_or_default();
    if !held.is_empty() {
        let places: Vec<MarkdownText> = held
            .iter()
            .map(|place| {
                let age = format_age(Some(&place.last_seen_at), now);
                let service = github_safe_text(Some(&place.service_name), 80);
                let store = github_safe_text(Some(&place.store_kind.to_lowercase()), 40);
                let data = github_safe_text(
                    Some(&with_article(if place.data_type_name.is_empty() {
                        "sensitive data"
                    } else {
                        &place.data_type_name
                    })),
                    120,
                );
                let location = FeedMarkdown::code(&github_safe_text(Some(&place.location), 200));
                let aged = if age.is_empty() {
                    String::new()
                } else {
                    format!(" {age}")
                };
                md(
                    &["**", "**'s ", " held ", " at ", "", ""],
                    &[t(&service), t(&store), t(&data), m(&location), t(&aged)],
                )
            })
            .collect();
        let places = listing(&places);
        parts.push(md(
            &["Production has held this before: ", "."],
            &[m(&places)],
        ));
    }
    if let Some(rule) = &production.masked_at_ingest_by {
        parts.push(if rule.is_empty() {
            md(
                &["Masked at ingest, but written by the code: whatever reads it before ingest reads it whole."],
                &[],
            )
        } else {
            let rule = github_safe_text(Some(rule), 120);
            md(
                &[
                    "Masked at ingest by the scrub rule **",
                    "**, but written by the code: whatever reads it before ingest reads it whole.",
                ],
                &[t(&rule)],
            )
        });
    }
    match (&production.store, &production.table) {
        (Some(store), Some(table)) => parts.push(table_knows(table, store, now)),
        (Some(store), None) => {
            let holds = store
                .data_type_names
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let name = github_safe_text(Some(&store.name), 120);
            let sensitivity = github_safe_text(Some(&store.sensitivity), 40);
            parts.push(if holds.is_empty() {
                md(
                    &["It is the store **", "**, which holds ", " data."],
                    &[t(&name), t(&sensitivity)],
                )
            } else {
                let holds = github_safe_text(Some(&holds), 200);
                md(
                    &["It is the store **", "**, which holds ", " data: ", "."],
                    &[t(&name), t(&sensitivity), t(&holds)],
                )
            });
        }
        _ => {}
    }
    join(&parts, " ")
}

/// What Data Security knows of a migration's table (`tableKnows`).
fn table_knows(
    table: &ProductionReviewLeakTableJson,
    store: &ProductionReviewLeakStoreJson,
    now: DateTime<Utc>,
) -> MarkdownText {
    let mut parts: Vec<MarkdownText> = Vec::new();
    let name = FeedMarkdown::code(&github_safe_text(Some(&table.name), 200));
    let holds = store
        .data_type_names
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let store_name = github_safe_text(Some(&store.name), 120);
    let sensitivity = github_safe_text(Some(&store.sensitivity), 40);
    parts.push(if holds.is_empty() {
        md(
            &[
                "The table ",
                " is in the store **",
                "**, which holds ",
                " data.",
            ],
            &[m(&name), t(&store_name), t(&sensitivity)],
        )
    } else {
        let holds = github_safe_text(Some(&holds), 200);
        md(
            &[
                "The table ",
                " is in the store **",
                "**, which holds ",
                " data: ",
                ".",
            ],
            &[m(&name), t(&store_name), t(&sensitivity), t(&holds)],
        )
    });
    if let Some(sentence) = store.exposure.as_deref().and_then(store_exposure_sentence) {
        parts.push(md(&["", ""], &[t(sentence)]));
    }
    if store.is_not_encrypted_at_rest == Some(true) {
        parts.push(md(&["", ""], &[t(STORE_NOT_ENCRYPTED_SENTENCE)]));
    }
    if !table.same_data.is_empty() {
        let columns: Vec<MarkdownText> = table
            .same_data
            .iter()
            .map(|column| {
                let age = format_age(Some(&column.last_seen_at), now);
                let data = github_safe_text(
                    Some(&with_article(if column.data_type_name.is_empty() {
                        "sensitive data"
                    } else {
                        &column.data_type_name
                    })),
                    120,
                );
                let location = FeedMarkdown::code(&github_safe_text(Some(&column.location), 200));
                let aged = if age.is_empty() {
                    String::new()
                } else {
                    format!(" {age}")
                };
                md(&["", " in ", "", ""], &[t(&data), m(&location), t(&aged)])
            })
            .collect();
        let columns = listing(&columns);
        parts.push(md(
            &[
                "Data Security found ",
                ": the new column copies what the table already holds.",
            ],
            &[m(&columns)],
        ));
    } else if !table.data_type_names.is_empty() {
        let found = github_safe_text(
            Some(
                &table
                    .data_type_names
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            200,
        );
        parts.push(md(
            &["Data Security found ", " in its columns."],
            &[t(&found)],
        ));
    }
    if table.other_store_count > 0 {
        let count = plural(
            table.other_store_count,
            "more store of the project holds",
            "more stores of the project hold",
        );
        parts.push(md(&["", " a table of this name."], &[t(&count)]));
    }
    join(&parts, " ")
}

/// The link-only comment: no fact of production in it (`linkBody`). When an SLO deploy freeze
/// is active, only a safe aggregate notice is said.
fn link_body(input: &CommentInput<'_>) -> MarkdownText {
    let is_sensitive_data_shown = sensitive_data_posting_of(input) != SensitiveDataPosting::None;
    let has = if is_sensitive_data_shown {
        has_production_signal(input.report) || has_slo_budget_signal(input.report)
    } else {
        has_signal(input.report)
    };
    let product = github_safe_text(Some(&input.product_name), 60);
    let term = input.pull_request_term;
    let finding = if has {
        md(
            &[
                "",
                " reviewed this ",
                " against production and found something worth a look in the code it changes.",
            ],
            &[t(&product), t(term)],
        )
    } else {
        md(
            &[
                "",
                " reviewed this ",
                " against production and found nothing that runs through its changes.",
            ],
            &[t(&product), t(term)],
        )
    };
    let budget = input.report.slo_error_budget.as_ref();
    let slo_notice = match budget.filter(|budget| budget.is_frozen) {
        Some(budget) if budget.flagged_as_feature_during_freeze => md(
            &["An SLO error-budget deploy freeze is currently active for linked services; non-fix changes are flagged for review."],
            &[],
        ),
        Some(_) => md(
            &["An SLO error-budget deploy freeze is currently active, and this ", " is marked exempt as a reliability/fix change."],
            &[t(term)],
        ),
        None => empty(),
    };
    let open = FeedMarkdown::link(t("Open the production review"), &input.review_url);
    let where_ = if input.is_public_repository == Some(true) {
        md(
            &[
                "This repository is public, so the review is in ",
                ", for members of the project: **",
                "**.",
            ],
            &[t(&product), m(&open)],
        )
    } else {
        md(
            &[
                "The review is in ",
                ", for members of the project: **",
                "**.",
            ],
            &[t(&product), m(&open)],
        )
    };
    if slo_notice.is_empty() {
        md(&["", " ", ""], &[m(&finding), m(&where_)])
    } else {
        md(
            &["", " ", " ", ""],
            &[m(&finding), m(&slo_notice), m(&where_)],
        )
    }
}

/// The review itself (`reviewBody`): the lead, the SLO error budget, then what production shows
/// - under OneUptime AI's read of what to watch, when there is one.
fn review_body(input: &CommentInput<'_>) -> MarkdownText {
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
fn hundredths(value: f64) -> String {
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
fn slo_error_budget_section(input: &CommentInput<'_>) -> MarkdownText {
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
fn lead(input: &CommentInput<'_>) -> MarkdownText {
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

fn nothing_found(input: &CommentInput<'_>) -> MarkdownText {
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

fn link_to(input: &CommentInput<'_>, path: &str) -> String {
    format!(
        "{}/{}/{path}",
        without_trailing_slashes(&input.dashboard_url),
        input.project_id
    )
}

fn describe_where(exception: &ProductionReviewExceptionJson) -> MarkdownText {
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

fn exceptions_section(input: &CommentInput<'_>) -> MarkdownText {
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

fn describe_operation_match(operation: &ProductionReviewOperationJson) -> &'static str {
    match operation.matched_by {
        ProductionReviewOperationMatch::CodeAttribute => "its spans name a file this changes",
        ProductionReviewOperationMatch::Route => "serves a route this changes",
        ProductionReviewOperationMatch::FunctionName => "named after a function this changes",
    }
}

/// The traces explorer's address of a service's spans over a window
/// (`toTracesExplorerQueryParams` of its service and time, as `URLSearchParams` writes them).
fn traces_query(service_id: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> String {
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

fn operations_section(input: &CommentInput<'_>) -> MarkdownText {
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

fn hot_functions_section(input: &CommentInput<'_>) -> MarkdownText {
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

fn incidents_section(input: &CommentInput<'_>) -> MarkdownText {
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

fn deploys_section(input: &CommentInput<'_>) -> MarkdownText {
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

fn suspect_commits_section(input: &CommentInput<'_>) -> MarkdownText {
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
fn data_section(input: &CommentInput<'_>) -> MarkdownText {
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
fn more(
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

fn footer(input: &CommentInput<'_>) -> MarkdownText {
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

#[cfg(test)]
mod tests;
