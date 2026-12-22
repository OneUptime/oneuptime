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

mod sections;

use sections::*;

use chrono::{DateTime, Utc};
use ou_code_host::github::app::check_runs::CheckRunConclusion;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};

use super::host::LineSuggestionFormat;
use super::report::{
    has_production_signal, has_signal, has_slo_budget_signal, notable_incidents,
    ProductionReviewDataChange, ProductionReviewDataImpactJson, ProductionReviewDataServiceJson,
    ProductionReviewDataStagingJson, ProductionReviewPosting, ProductionReviewReport,
    ProductionReviewSection, ProductionReviewSloFreezeCheckEnforcement, SensitiveDataPosting,
};
use super::sensitive_report::{
    failing_points, fails_check, points, ProductionReviewLeakJson,
    ProductionReviewLeakProductionJson, ProductionReviewLeakStoreJson,
    ProductionReviewLeakSuggestionJson, ProductionReviewLeakTableJson, SENSITIVE_DATA_LIMITS,
};
use text::{format_age, github_safe_ai_text, github_safe_text, plural, with_article};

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
pub(super) fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

/// Text placed in a template, escaped for where it sits.
pub(super) fn t(text: &str) -> MarkdownArg<'_> {
    MarkdownArg::Text(text)
}

/// Markdown placed in a template as it is.
pub(super) fn m(markdown: &MarkdownText) -> MarkdownArg<'_> {
    MarkdownArg::Markdown(markdown)
}

pub(super) fn empty() -> MarkdownText {
    FeedMarkdown::as_markdown("")
}

/// `FeedMarkdown.join(parts, separator)` of the parts that say something.
pub(super) fn join_said(parts: &[MarkdownText], separator: &str) -> MarkdownText {
    let said: Vec<MarkdownArg<'_>> = parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(MarkdownArg::Markdown)
        .collect();
    FeedMarkdown::join(&said, separator)
}

/// `FeedMarkdown.join(parts, separator)`.
pub(super) fn join(parts: &[MarkdownText], separator: &str) -> MarkdownText {
    let all: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&all, separator)
}

pub(super) fn bullet_list(items: &[MarkdownText]) -> MarkdownText {
    let all: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::bullet_list(&all, None)
}

/// "a, b and c" of pieces already Markdown (`listing`).
pub(super) fn listing(items: &[MarkdownText]) -> MarkdownText {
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
pub(super) fn reviewed_at(report: &ProductionReviewReport) -> DateTime<Utc> {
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
pub(super) fn slice_units(line: &str, max: usize) -> String {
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
pub(super) fn js_number_text(value: f64) -> String {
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
pub(super) fn slo_freeze_check_escalation(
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

pub(super) fn heading(input: &CommentInput<'_>) -> MarkdownText {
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
pub(super) fn suggestion_block(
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
pub(super) fn sensitive_data_point(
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
pub(super) fn production_knows(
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
pub(super) fn table_knows(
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
pub(super) fn link_body(input: &CommentInput<'_>) -> MarkdownText {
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

#[cfg(test)]
mod tests;
