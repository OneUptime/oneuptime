//! A cloud cost report in its reader's words (`Types/Cloud/CloudCostReportWords`):
//! its sentences in their language, from the locale files the Dashboard's
//! wording is copied to, so the Reports page's preview and the email read
//! the same. What the clouds and the team wrote - services, accounts,
//! groups, the report's name - reads as written.
//!
//! Its money, days and percents are written as their language writes them:
//! "$4,120", "Nov 16 – 22, 2026" and "12%" in English, "4.120 €",
//! "16.–22. Nov. 2026" and "12 %" in German ([`ou_i18n::intl`]).

use super::content::{BudgetLine, ReportContent, ReportLine};
use chrono::{Datelike, NaiveDate};
use ou_analytics_api::cloud_cost::csv::allocation_change;
use ou_i18n::{intl, ServerTranslator};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde::Serialize;

/// "What every account cost from {{start}} to {{end}}."
pub const REPORT_LEAD_ALL: &str = "What every account cost from {{start}} to {{end}}.";
/// "What {{name}} cost from {{start}} to {{end}}."
pub const REPORT_LEAD_ONE: &str = "What {{name}} cost from {{start}} to {{end}}.";
const REPORT_TOTAL: &str = "Total";
const REPORT_CHANGE_UP: &str = "{{percent}} more than {{previous}}";
const REPORT_CHANGE_DOWN: &str = "{{percent}} less than {{previous}}";
const REPORT_CHANGE_SAME: &str = "The same as {{previous}}";
const REPORT_PREVIOUS_AMOUNT: &str = "It was {{amount}} {{previous}}.";
const REPORT_BUDGET: &str = "Budget";
const REPORT_BUDGET_LINE: &str = "{{spent}} of {{amount}} in {{month}}";
/// Of a quarter's or a year's budget: its first and its last month.
const REPORT_BUDGET_MONTHS_LINE: &str = "{{spent}} of {{amount}} from {{start}} to {{end}}";
const REPORT_SAVINGS: &str = "Savings waiting";
const REPORT_SAVINGS_PER_MONTH: &str = "{{amount}} a month";
const REPORT_COMMITMENTS: &str = "Commitments cover";
const REPORT_COMMITMENTS_USED: &str = "{{percent}} of them used";
const REPORT_NO_COMMITMENTS: &str = "No commitments";
const REPORT_RISES: &str = "Rose the most";
const REPORT_FALLS: &str = "Fell the most";
const REPORT_BY_GROUP: &str = "By cost group";
const REPORT_UNALLOCATED: &str = "Unallocated";
const REPORT_UNUSUAL_DAYS: &str = "Unusual days";
const REPORT_UNUSUAL_DAY_VALUE: &str = "{{amount}}, usually {{usual}}";
const REPORT_WHOLE_ACCOUNT: &str = "The whole account";
const REPORT_LARGEST_SAVINGS: &str = "Largest savings waiting";
const REPORT_NOTHING_COST: &str = "Nothing cost anything in this period.";
const REPORT_OPEN_COSTS: &str = "Open Costs";
const REPORT_BASIS_NOTE: &str = "Cost basis: {{basis}}. Currency: {{currency}}. A cloud reports the last day or two late, and in part.";
const REPORT_OTHER_CURRENCIES: &str = "Left out, as billed in another currency: {{accounts}}.";
const REPORT_CONVERTED_CURRENCIES: &str =
    "In US dollars, as their cloud converted their costs: {{accounts}}.";
/// "The figures are attached as a CSV."
pub const REPORT_CSV_ATTACHED: &str = "The figures are attached as a CSV.";
/// What a cost group's team is sent as the lead of its section.
pub const REPORT_GROUP_SECTION: &str =
    "Your team's cost group, {{name}}, in the report {{report}}.";
/// Why someone the report names, or on a team it names, gets it.
pub const REPORT_WHY_MEMBER: &str = "You get this report because it is sent to you, or to a team you are on, in {{project}}. Turn cloud cost reports off in your notification settings.";
/// Why a cost group's team gets its section.
pub const REPORT_WHY_GROUP: &str = "You get this section because your team owns the {{name}} cost group in {{project}}. Turn cloud cost reports off in your notification settings.";
/// Why an address outside the project gets it.
pub const REPORT_WHY_ADDRESS: &str = "This report is sent to this address from {{project}} on OneUptime. Ask the person who sends it to take the address off.";

/// What a row's figure did against the period before (`CloudCostReportTone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    /// It rose.
    Up,
    /// It fell.
    Down,
    /// It stayed.
    Flat,
}

/// A row of a section, written (`CloudCostReportTextRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct TextRow {
    /// What it is.
    pub name: String,
    /// Its figure.
    pub value: String,
    /// What is said under it.
    pub hint: Option<String>,
    /// What its figure did.
    pub tone: Option<Tone>,
}

/// A section, written (`CloudCostReportTextSection`).
#[derive(Debug, Clone, PartialEq)]
pub struct TextSection {
    /// Its heading.
    pub title: String,
    /// Its rows.
    pub rows: Vec<TextRow>,
}

/// A figure of the strip under the total (`CloudCostReportStat`).
#[derive(Debug, Clone, PartialEq)]
pub struct Stat {
    /// What it is.
    pub label: String,
    /// The figure.
    pub value: String,
    /// What is said under it.
    pub hint: Option<String>,
}

/// Everything a report says, in a reader's words (`CloudCostReportText`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReportText {
    /// The email's subject.
    pub subject: String,
    /// The report's name.
    pub title: String,
    /// What it is of, from when to when.
    pub lead: String,
    /// "Total".
    pub total_label: String,
    /// The total.
    pub total: String,
    /// "12% more than the week before", or nothing to compare with.
    pub change: Option<String>,
    /// What the total did.
    pub change_tone: Tone,
    /// What the period before came to.
    pub previous: String,
    /// The strip under the total: budget, savings, commitments.
    pub stats: Vec<Stat>,
    /// The sections.
    pub sections: Vec<TextSection>,
    /// The notes at its foot.
    pub notes: Vec<String>,
    /// "Open Costs".
    pub button_text: String,
    /// Where the button opens.
    pub costs_url: String,
    /// The same, for a Slack or Microsoft Teams message: Markdown lines.
    pub chat_lines: Vec<String>,
    /// One line, for a text message or a phone's notification.
    pub short_text: String,
}

/// JavaScript's `toFixed`: the nearest of the figures with `decimals`
/// places to `value` itself, the larger of two as near.
fn js_to_fixed(value: f64, decimals: usize) -> String {
    let sign = if value < 0.0 { "-" } else { "" };
    let exact = format!("{:.60}", value.abs());
    let (whole, fraction) = exact.split_once('.').unwrap_or((&exact, ""));
    let rest = fraction.get(decimals..).unwrap_or("");
    let is_tie = rest.starts_with('5') && rest[1..].bytes().all(|b| b == b'0');
    let rounded = if is_tie {
        let scale = 10f64.powi(i32::try_from(decimals).unwrap_or(0));
        let kept = format!("{whole}.{}", fraction.get(..decimals).unwrap_or(""));
        let up = (kept.parse::<f64>().unwrap_or(0.0) * scale).round() + 1.0;
        format!("{:.decimals$}", up / scale)
    } else {
        format!("{:.decimals$}", value.abs())
    };
    format!("{sign}{rounded}")
}

/// An amount as `language` writes money (`formatCloudCostMoney`): whole from
/// a thousand ("$4,120", "4.120 €"), two decimals below it ("$12.40").
pub fn format_money(amount: f64, currency: &str, whole: bool, language: &str) -> String {
    let amount = if amount.is_finite() { amount } else { 0.0 };
    let code = if currency.is_empty() { "USD" } else { currency }.to_uppercase();
    let is_whole = whole || amount.abs() >= 1000.0;
    let decimals = if is_whole { 0 } else { 2 };
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        // Intl refuses a code that is no currency's: Node's own fallback.
        return format!("{code} {}", js_to_fixed(amount, decimals));
    }
    intl::format_money(language, amount, &code, decimals)
}

/// A day as the costs keep it, "2026-11-16".
fn parse_day(text: &str) -> Option<intl::Day> {
    let day = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    Some(intl::Day {
        year: day.year(),
        month: day.month(),
        day: day.day(),
    })
}

/// A day, or two, as `language` writes dates (`formatCloudCostDays`):
/// "Nov 16, 2026", "Nov 16 – 22, 2026", "16.–22. Nov. 2026". As stored when
/// it is no day.
pub fn format_days(start: &str, last_day: Option<&str>, language: &str) -> String {
    match last_day.filter(|last| *last != start) {
        None => parse_day(start)
            .map_or_else(|| start.to_string(), |day| intl::format_day(language, day)),
        Some(last) => match (parse_day(start), parse_day(last)) {
            (Some(first), Some(last)) => intl::format_day_range(language, first, last),
            _ => format!("{start} – {last}"),
        },
    }
}

/// A month, "2026-11", as `language` writes it: "November 2026" (`formatCloudCostMonth`).
pub fn format_month(month: &str, language: &str) -> String {
    parse_day(&format!("{month}-01")).map_or_else(
        || month.to_string(),
        |day| intl::format_month(language, day),
    )
}

/// A change in the reader's words and its tone, or nothing to compare
/// with (`getCloudCostReportChange`).
pub fn report_change(
    current: f64,
    previous: f64,
    previous_label: &str,
    translator: &ServerTranslator,
) -> Option<(String, Tone)> {
    let change = allocation_change(current, Some(previous))?;
    if change.abs() < 0.5 {
        return Some((
            translator.translate_template(REPORT_CHANGE_SAME, &[("previous", previous_label)]),
            Tone::Flat,
        ));
    }
    let percent = intl::format_percent(translator.language(), change);
    let template = if change > 0.0 {
        REPORT_CHANGE_UP
    } else {
        REPORT_CHANGE_DOWN
    };
    Some((
        translator.translate_template(
            template,
            &[("percent", &percent), ("previous", previous_label)],
        ),
        if change > 0.0 { Tone::Up } else { Tone::Down },
    ))
}

fn delta_text(line: &ReportLine, currency: &str, language: &str) -> String {
    let delta = line.amount - line.previous_amount;
    let money = format_money(delta.abs(), currency, false, language);
    if delta >= 0.0 {
        format!("+{money}")
    } else {
        format!("\u{2212}{money}")
    }
}

fn tone_of(line: &ReportLine) -> Tone {
    let delta = line.amount - line.previous_amount;
    if delta.abs() < 0.005 {
        Tone::Flat
    } else if delta > 0.0 {
        Tone::Up
    } else {
        Tone::Down
    }
}

/// `CLOUD_COST_REPORT_PREVIOUS_LABELS`: what the period before is called.
pub fn previous_label(period: &str) -> &'static str {
    match period {
        "LastMonth" => "the month before",
        "MonthToDate" => "last month by the same day",
        _ => "the week before",
    }
}

/// `CLOUD_COST_BASIS_LABELS`.
fn basis_label(basis: &str) -> Option<&'static str> {
    match basis {
        "billed" => Some("Billed"),
        "amortized" => Some("Amortized"),
        "net" => Some("Net"),
        _ => None,
    }
}

fn budget_value(line: &BudgetLine, money: &dyn Fn(f64) -> String, language: &str) -> String {
    if line.amount > 0.0 {
        intl::format_percent(language, (line.spent / line.amount) * 100.0)
    } else {
        money(line.spent)
    }
}

/// "$2,500 of $5,000 in November 2026", or of a quarter's or a year's budget "$2,500 of $9,000
/// from October 2026 to December 2026".
fn budget_hint(
    line: &BudgetLine,
    whole: bool,
    currency: &str,
    translator: &ServerTranslator,
) -> String {
    let language = translator.language();
    let spent = format_money(line.spent, currency, false, language);
    let amount = format_money(line.amount, currency, whole, language);
    let first_month = format_month(&line.month, language);
    if line.month == line.last_month {
        return translator.translate_template(
            REPORT_BUDGET_LINE,
            &[
                ("spent", &spent),
                ("amount", &amount),
                ("month", &first_month),
            ],
        );
    }
    translator.translate_template(
        REPORT_BUDGET_MONTHS_LINE,
        &[
            ("spent", &spent),
            ("amount", &amount),
            ("start", &first_month),
            ("end", &format_month(&line.last_month, language)),
        ],
    )
}

fn row_line(row: &TextRow) -> String {
    match &row.hint {
        Some(hint) => FeedMarkdown::template(
            &["- ", ": ", " (", ")"],
            &[
                MarkdownArg::Text(&row.name),
                MarkdownArg::Text(&row.value),
                MarkdownArg::Text(hint),
            ],
        )
        .into_string(),
        None => FeedMarkdown::template(
            &["- ", ": ", ""],
            &[MarkdownArg::Text(&row.name), MarkdownArg::Text(&row.value)],
        )
        .into_string(),
    }
}

/// Everything a report says, in the reader's words (`writeCloudCostReport`):
/// what the email, the chat message and a phone's line are made of.
pub fn write_report(content: &ReportContent, translator: &ServerTranslator) -> ReportText {
    let section = &content.section;
    let currency = content.currency.as_str();
    let language = translator.language();
    let money = |amount: f64| format_money(amount, currency, false, language);
    let percent = |value: f64| intl::format_percent(language, value);
    let start_text = format_days(&content.start, None, language);
    let end_text = format_days(&content.last_day, None, language);
    let previous_label = translator.translate_text(previous_label(&content.period));
    let lead = if section.name.is_empty() {
        translator.translate_template(
            REPORT_LEAD_ALL,
            &[("start", &start_text), ("end", &end_text)],
        )
    } else {
        translator.translate_template(
            REPORT_LEAD_ONE,
            &[
                ("name", &section.name),
                ("start", &start_text),
                ("end", &end_text),
            ],
        )
    };
    let change = report_change(
        section.total,
        section.previous_total,
        &previous_label,
        translator,
    );
    let previous = translator.translate_template(
        REPORT_PREVIOUS_AMOUNT,
        &[
            ("amount", &money(section.previous_total)),
            ("previous", &previous_label),
        ],
    );

    let mut stats: Vec<Stat> = Vec::new();
    // Under the total, a budget for all of it: a group's is in the list, with its group.
    let budget_of_all = section
        .budgets
        .first()
        .filter(|budget| budget.group_name.is_none());
    if let Some(budget) = budget_of_all {
        let whole = budget.amount.fract() == 0.0;
        stats.push(Stat {
            label: translator.translate_text(REPORT_BUDGET),
            value: budget_value(budget, &money, language),
            hint: Some(budget_hint(budget, whole, currency, translator)),
        });
    }
    if let Some(savings) = section.savings.as_ref().filter(|savings| savings.count > 0) {
        stats.push(Stat {
            label: translator.translate_text(REPORT_SAVINGS),
            value: translator.translate_template(
                REPORT_SAVINGS_PER_MONTH,
                &[("amount", &money(savings.monthly_savings))],
            ),
            hint: Some(translator.translate_plural(
                "{{count}} recommendation",
                "{{count}} recommendations",
                i64::try_from(savings.count).unwrap_or(i64::MAX),
                &[],
            )),
        });
    }
    if let Some(commitments) = &section.commitments {
        let covered = commitments
            .covered_percent
            .filter(|_| commitments.has_commitments);
        let used = commitments
            .used_percent
            .filter(|_| commitments.has_commitments);
        stats.push(Stat {
            label: translator.translate_text(REPORT_COMMITMENTS),
            value: covered
                .map_or_else(|| translator.translate_text(REPORT_NO_COMMITMENTS), percent),
            hint: used.map(|used| {
                translator
                    .translate_template(REPORT_COMMITMENTS_USED, &[("percent", &percent(used))])
            }),
        });
    }

    let line_row = |line: &ReportLine| TextRow {
        name: line.name.clone(),
        value: money(line.amount),
        hint: Some(delta_text(line, currency, language)),
        tone: Some(tone_of(line)),
    };
    let mut sections: Vec<TextSection> = Vec::new();
    if let Some(groups) = section.groups.as_ref().filter(|groups| !groups.is_empty()) {
        let mut rows: Vec<TextRow> = groups.iter().map(line_row).collect();
        if let Some(unallocated) = &section.unallocated {
            rows.push(line_row(&ReportLine {
                key: String::new(),
                name: translator.translate_text(REPORT_UNALLOCATED),
                amount: unallocated.amount,
                previous_amount: unallocated.previous_amount,
            }));
        }
        sections.push(TextSection {
            title: translator.translate_text(REPORT_BY_GROUP),
            rows,
        });
    }
    if !section.rises.is_empty() {
        sections.push(TextSection {
            title: translator.translate_text(REPORT_RISES),
            rows: section.rises.iter().map(line_row).collect(),
        });
    }
    if !section.falls.is_empty() {
        sections.push(TextSection {
            title: translator.translate_text(REPORT_FALLS),
            rows: section.falls.iter().map(line_row).collect(),
        });
    }
    if section.budgets.len() > usize::from(budget_of_all.is_some()) {
        sections.push(TextSection {
            title: translator.translate_text(REPORT_BUDGET),
            rows: section
                .budgets
                .iter()
                .map(|line| TextRow {
                    name: match &line.group_name {
                        Some(group) if *group != line.name => format!("{} · {group}", line.name),
                        _ => line.name.clone(),
                    },
                    value: budget_value(line, &money, language),
                    hint: Some(budget_hint(line, false, currency, translator)),
                    tone: None,
                })
                .collect(),
        });
    }
    if !section.unusual_days.is_empty() {
        sections.push(TextSection {
            title: translator.translate_text(REPORT_UNUSUAL_DAYS),
            rows: section
                .unusual_days
                .iter()
                .map(|day| {
                    let what = if day.service.is_empty() {
                        translator.translate_text(REPORT_WHOLE_ACCOUNT)
                    } else {
                        day.service.clone()
                    };
                    TextRow {
                        name: format!("{} · {what}", format_days(&day.day, None, language)),
                        value: translator.translate_template(
                            REPORT_UNUSUAL_DAY_VALUE,
                            &[("amount", &money(day.amount)), ("usual", &money(day.usual))],
                        ),
                        hint: Some(day.account_name.clone()).filter(|name| !name.is_empty()),
                        tone: Some(Tone::Up),
                    }
                })
                .collect(),
        });
    }
    if let Some(savings) = section
        .savings
        .as_ref()
        .filter(|savings| !savings.top.is_empty())
    {
        sections.push(TextSection {
            title: translator.translate_text(REPORT_LARGEST_SAVINGS),
            rows: savings
                .top
                .iter()
                .map(|saving| {
                    let hint = [saving.resource_name.as_str(), saving.account_name.as_str()]
                        .into_iter()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<&str>>()
                        .join(" · ");
                    TextRow {
                        name: saving.action.clone(),
                        value: translator.translate_template(
                            REPORT_SAVINGS_PER_MONTH,
                            &[("amount", &money(saving.monthly_savings))],
                        ),
                        hint: Some(hint).filter(|hint| !hint.is_empty()),
                        tone: None,
                    }
                })
                .collect(),
        });
    }

    let basis = basis_label(&content.basis).map_or_else(
        || content.basis.clone(),
        |label| translator.translate_text(label),
    );
    let mut notes: Vec<String> = Vec::new();
    if section.total == 0.0 && section.previous_total == 0.0 {
        notes.push(translator.translate_text(REPORT_NOTHING_COST));
    }
    notes.push(translator.translate_template(
        REPORT_BASIS_NOTE,
        &[("basis", &basis), ("currency", currency)],
    ));
    let accounts_text = |accounts: &[super::content::AccountCurrency]| {
        accounts
            .iter()
            .map(|account| format!("{} ({})", account.name, account.currency))
            .collect::<Vec<String>>()
            .join(", ")
    };
    if !content.converted_currencies.is_empty() {
        notes.push(translator.translate_template(
            REPORT_CONVERTED_CURRENCIES,
            &[("accounts", &accounts_text(&content.converted_currencies))],
        ));
    }
    if !content.other_currencies.is_empty() {
        notes.push(translator.translate_template(
            REPORT_OTHER_CURRENCIES,
            &[("accounts", &accounts_text(&content.other_currencies))],
        ));
    }

    let total_label = translator.translate_text(REPORT_TOTAL);
    let total = money(section.total);
    let change_suffix = change
        .as_ref()
        .map_or_else(String::new, |(text, _)| format!(" ({text})"));
    let mut chat_lines = vec![
        FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&lead)]).into_string(),
        FeedMarkdown::template(
            &["", ": **", "**", ""],
            &[
                MarkdownArg::Text(&total_label),
                MarkdownArg::Text(&total),
                MarkdownArg::Text(&change_suffix),
            ],
        )
        .into_string(),
    ];
    for stat in &stats {
        chat_lines.push(match &stat.hint {
            Some(hint) => FeedMarkdown::template(
                &["", ": ", " (", ")"],
                &[
                    MarkdownArg::Text(&stat.label),
                    MarkdownArg::Text(&stat.value),
                    MarkdownArg::Text(hint),
                ],
            )
            .into_string(),
            None => FeedMarkdown::template(
                &["", ": ", ""],
                &[
                    MarkdownArg::Text(&stat.label),
                    MarkdownArg::Text(&stat.value),
                ],
            )
            .into_string(),
        });
    }
    for text_section in sections.iter().take(2) {
        chat_lines.push(String::new());
        chat_lines.push(
            FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&text_section.title)])
                .into_string(),
        );
        chat_lines.extend(text_section.rows.iter().take(5).map(row_line));
    }
    let period_days = format_days(&content.start, Some(&content.last_day), language);
    ReportText {
        subject: format!("{}: {period_days}", content.report_name),
        title: content.report_name.clone(),
        lead,
        total_label,
        total: total.clone(),
        change: change.as_ref().map(|(text, _)| text.clone()),
        change_tone: change.as_ref().map_or(Tone::Flat, |(_, tone)| *tone),
        previous,
        stats,
        sections,
        notes,
        button_text: translator.translate_text(REPORT_OPEN_COSTS),
        costs_url: content.costs_url.clone(),
        chat_lines,
        short_text: format!(
            "{}: {total}, {period_days}{change_suffix}",
            content.report_name
        ),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::content::{
        AccountCurrency, CommitmentsSection, ReportSection, Saving, SavingsSection, Unallocated,
        UnusualDay,
    };
    use super::*;

    #[test]
    fn money_is_whole_from_a_thousand_and_written_as_its_language_writes_it() {
        let english =
            |amount: f64, currency: &str, whole: bool| format_money(amount, currency, whole, "en");
        assert_eq!(english(4120.4, "usd", false), "$4,120");
        assert_eq!(english(12.4, "USD", false), "$12.40");
        assert_eq!(english(-1234.5, "EUR", false), "-€1,235");
        assert_eq!(english(1.005, "USD", false), "$1.01");
        assert_eq!(english(999.995, "USD", false), "$1,000.00");
        assert_eq!(english(12.0, "CHF", true), "CHF\u{a0}12");
        assert_eq!(english(f64::NAN, "", false), "$0.00");
        assert_eq!(english(2.5, "US", false), "US 2.50");
        assert_eq!(format_money(4120.4, "EUR", false, "de"), "4.120\u{a0}€");
        assert_eq!(format_money(12.4, "USD", false, "fr"), "12,40\u{a0}$US");
        assert_eq!(format_money(4120.0, "JPY", false, "ja"), "￥4,120");
    }

    #[test]
    fn days_and_months_are_written_as_their_language_writes_them() {
        let week = |language: &str| format_days("2026-11-16", Some("2026-11-22"), language);
        assert_eq!(format_days("2026-11-16", None, "en"), "Nov 16, 2026");
        assert_eq!(
            format_days("2026-11-16", Some("2026-11-16"), "en"),
            "Nov 16, 2026"
        );
        assert_eq!(week("en"), "Nov 16\u{2009}–\u{2009}22, 2026");
        assert_eq!(week("de"), "16.–22. Nov. 2026");
        assert_eq!(week("fr"), "16–22 nov. 2026");
        assert_eq!(week("ja"), "2026/11/16～2026/11/22");
        assert_eq!(format_days("soon", Some("later"), "en"), "soon – later");
        assert_eq!(format_month("2026-11", "en"), "November 2026");
        assert_eq!(format_month("2026-11", "fr"), "novembre 2026");
        assert_eq!(format_month("2026-11", "ja"), "2026年11月");
        assert_eq!(js_to_fixed(2.5, 0), "3");
        assert_eq!(js_to_fixed(1.005, 2), "1.00");
        assert_eq!(js_to_fixed(0.125, 2), "0.13");
        assert_eq!(js_to_fixed(-12.4, 2), "-12.40");
    }

    #[test]
    fn a_change_under_half_a_percent_is_the_same() {
        let english = ServerTranslator::for_reader(Some("en"));
        assert_eq!(
            report_change(100.4, 100.0, "the week before", &english),
            Some(("The same as the week before".to_string(), Tone::Flat))
        );
        assert_eq!(
            report_change(112.0, 100.0, "the week before", &english),
            Some(("12% more than the week before".to_string(), Tone::Up))
        );
        assert_eq!(
            report_change(50.0, 100.0, "the month before", &english),
            Some(("50% less than the month before".to_string(), Tone::Down))
        );
        assert_eq!(report_change(50.0, 0.0, "the week before", &english), None);
        let german = ServerTranslator::for_reader(Some("de"));
        let (text, _) = report_change(112.0, 100.0, "in der Woche davor", &german)
            .unwrap_or((String::new(), Tone::Flat));
        assert!(text.starts_with("12\u{a0}% "), "{text}");
    }

    fn budget(
        name: &str,
        group: Option<&str>,
        spent: f64,
        amount: f64,
        [month, last_month]: [&str; 2],
    ) -> BudgetLine {
        BudgetLine {
            name: name.to_string(),
            group_name: group.map(str::to_string),
            amount,
            spent,
            month: month.to_string(),
            last_month: last_month.to_string(),
            basis: "billed".to_string(),
        }
    }

    /// A week's report with nothing but `budgets` to say, as `language` words it.
    pub(in crate::cloud_cost_reports) fn written(
        budgets: Vec<BudgetLine>,
        language: &str,
    ) -> ReportText {
        let content = ReportContent {
            report_id: "rep-1".to_string(),
            report_name: "Weekly cloud costs".to_string(),
            project_name: "Acme".to_string(),
            scope: "CostView".to_string(),
            period: "LastWeek".to_string(),
            start: "2026-11-16".to_string(),
            last_day: "2026-11-22".to_string(),
            previous_start: "2026-11-09".to_string(),
            previous_last_day: "2026-11-15".to_string(),
            currency: "USD".to_string(),
            basis: "billed".to_string(),
            section: ReportSection {
                kind: "summary".to_string(),
                group_id: None,
                name: "By team".to_string(),
                total: 1200.0,
                previous_total: 1000.0,
                rises: Vec::new(),
                falls: Vec::new(),
                groups: None,
                unallocated: None,
                budgets,
                unusual_days: Vec::new(),
                savings: None,
                commitments: None,
            },
            other_currencies: Vec::new(),
            converted_currencies: Vec::new(),
            costs_url: "https://oneuptime.example/dashboard/p/cloud/costs".to_string(),
            csv: String::new(),
            csv_file_name: "weekly.csv".to_string(),
            read_at: "2026-11-23T08:00:00Z".to_string(),
        };
        write_report(&content, &ServerTranslator::for_reader(Some(language)))
    }

    #[test]
    fn a_budgets_line_says_its_period_and_the_group_it_is_for() {
        let budgets = vec![
            budget("Cloud", None, 9500.0, 10000.0, ["2026-10", "2026-12"]),
            budget("The year", None, 700.0, 1000.0, ["2026-11", "2026-11"]),
            budget(
                "Card fees",
                Some("Payments"),
                50.0,
                200.0,
                ["2026-04", "2027-03"],
            ),
            budget("Data", Some("Data"), 150.0, 100.0, ["2026-11", "2026-11"]),
        ];
        let text = written(budgets.clone(), "en");
        let hint = "$9,500 of $10,000 from October 2026 to December 2026";
        assert_eq!(text.stats.len(), 1);
        assert_eq!(text.stats[0].value, "95%");
        assert_eq!(text.stats[0].hint.as_deref(), Some(hint));
        assert!(text.chat_lines.contains(&format!("Budget: 95% ({hint})")));
        let rows = |text: &ReportText| -> Vec<(String, String, String)> {
            text.sections
                .iter()
                .flat_map(|section| section.rows.iter())
                .map(|row| {
                    let hint = row.hint.clone().unwrap_or_default();
                    (row.name.clone(), row.value.clone(), hint)
                })
                .collect()
        };
        let row = |name: &str, value: &str, hint: &str| {
            (name.to_string(), value.to_string(), hint.to_string())
        };
        assert_eq!(
            rows(&text),
            [
                row("Cloud", "95%", hint),
                row("The year", "70%", "$700.00 of $1,000 in November 2026"),
                row(
                    "Card fees · Payments",
                    "25%",
                    "$50.00 of $200.00 from April 2026 to March 2027"
                ),
                row("Data", "150%", "$150.00 of $100.00 in November 2026"),
            ]
        );
        // A group's budget is never said of the whole: it stands in the list, with its group.
        let of_a_group = written(budgets[2..3].to_vec(), "en");
        assert!(of_a_group.stats.is_empty());
        assert_eq!(rows(&of_a_group).len(), 1);
        let one = written(budgets[..1].to_vec(), "de");
        assert!(one.sections.is_empty());
        assert_eq!(
            one.stats[0].hint.as_deref(),
            Some("9.500\u{a0}$ von 10.000\u{a0}$, Oktober 2026 bis Dezember 2026")
        );
    }

    #[test]
    fn write_report_renders_all_sections_stats_notes_and_languages() {
        assert_eq!(previous_label("LastMonth"), "the month before");
        assert_eq!(previous_label("MonthToDate"), "last month by the same day");
        assert_eq!(previous_label("LastWeek"), "the week before");
        assert_eq!(basis_label("billed"), Some("Billed"));
        assert_eq!(basis_label("amortized"), Some("Amortized"));
        assert_eq!(basis_label("net"), Some("Net"));
        assert_eq!(basis_label("other"), None);

        let content = ReportContent {
            report_id: "rep-1".to_string(),
            report_name: "Weekly Cloud Spend".to_string(),
            project_name: "Acme".to_string(),
            scope: "AllAccounts".to_string(),
            period: "LastWeek".to_string(),
            basis: "amortized".to_string(),
            start: "2026-11-16".to_string(),
            last_day: "2026-11-22".to_string(),
            previous_start: "2026-11-09".to_string(),
            previous_last_day: "2026-11-15".to_string(),
            currency: "USD".to_string(),
            costs_url: "https://app.oneuptime.test/dashboard/p/cloud-costs".to_string(),
            csv: "service,amount\nEC2,6000\n".to_string(),
            csv_file_name: "weekly.csv".to_string(),
            read_at: "2026-11-23T08:00:00Z".to_string(),
            section: ReportSection {
                kind: "summary".to_string(),
                group_id: None,
                name: "Production AWS".to_string(),
                total: 12500.0,
                previous_total: 10000.0,
                groups: Some(vec![ReportLine {
                    key: "compute".to_string(),
                    name: "Compute".to_string(),
                    amount: 8000.0,
                    previous_amount: 7000.0,
                }]),
                unallocated: Some(Unallocated {
                    amount: 500.0,
                    previous_amount: 400.0,
                }),
                rises: vec![ReportLine {
                    key: "ec2".to_string(),
                    name: "Amazon EC2".to_string(),
                    amount: 6000.0,
                    previous_amount: 4500.0,
                }],
                falls: vec![ReportLine {
                    key: "s3".to_string(),
                    name: "Amazon S3".to_string(),
                    amount: 800.0,
                    previous_amount: 1200.0,
                }],
                budgets: vec![
                    budget(
                        "Prod Monthly",
                        None,
                        9500.0,
                        10000.0,
                        ["2026-11", "2026-11"],
                    ),
                    budget("Dev Monthly", None, 200.0, 0.0, ["2026-11", "2026-11"]),
                ],
                unusual_days: vec![
                    UnusualDay {
                        day: "2026-11-20".to_string(),
                        account_name: "Prod AWS".to_string(),
                        service: "Amazon RDS".to_string(),
                        amount: 2400.0,
                        usual: 1100.0,
                    },
                    UnusualDay {
                        day: "2026-11-21".to_string(),
                        account_name: String::new(),
                        service: String::new(),
                        amount: 3100.0,
                        usual: 1500.0,
                    },
                ],
                savings: Some(SavingsSection {
                    count: 3,
                    monthly_savings: 1450.0,
                    top: vec![Saving {
                        action: "Delete idle NAT gateway".to_string(),
                        resource_name: "nat-123".to_string(),
                        account_name: "Prod AWS".to_string(),
                        monthly_savings: 450.0,
                    }],
                }),
                commitments: Some(CommitmentsSection {
                    has_commitments: true,
                    covered_percent: Some(68.5),
                    used_percent: Some(94.2),
                }),
            },
            other_currencies: vec![AccountCurrency {
                name: "EU Account".to_string(),
                currency: "EUR".to_string(),
            }],
            converted_currencies: vec![AccountCurrency {
                name: "UK Account".to_string(),
                currency: "GBP".to_string(),
            }],
        };

        let en = ServerTranslator::for_reader(Some("en"));
        let text = write_report(&content, &en);
        assert!(text.subject.contains("Weekly Cloud Spend"));
        assert!(text.stats.len() >= 2);
        assert!(text.sections.len() >= 5);
        assert!(text.notes.len() >= 3);
        assert!(!text.chat_lines.is_empty());
        assert!(text.short_text.contains("Weekly Cloud Spend"));

        // Also cover single-budget stat, no commitments, zero spend, and custom basis + German locale
        let mut minimal = content;
        minimal.basis = "custom-basis".to_string();
        minimal.section.total = 0.0;
        minimal.section.previous_total = 0.0;
        minimal.section.budgets.truncate(1);
        minimal.section.commitments = Some(CommitmentsSection {
            has_commitments: false,
            covered_percent: None,
            used_percent: None,
        });
        minimal.section.savings = None;
        let de = ServerTranslator::for_reader(Some("de"));
        let text_de = write_report(&minimal, &de);
        assert!(text_de.stats.iter().any(|s| s.hint.is_some()));
        assert!(text_de.notes.len() >= 4);
    }

    #[test]
    fn chat_lines_escape_names_with_markdown_and_mentions() {
        let content = ReportContent {
            report_id: "rep-escape".to_string(),
            report_name: "Weekly".to_string(),
            project_name: "Acme".to_string(),
            scope: "AllAccounts".to_string(),
            period: "LastWeek".to_string(),
            basis: "amortized".to_string(),
            start: "2026-10-01".to_string(),
            last_day: "2026-10-07".to_string(),
            previous_start: "2026-09-24".to_string(),
            previous_last_day: "2026-09-30".to_string(),
            currency: "USD".to_string(),
            costs_url: "https://app.example.com/costs".to_string(),
            csv: String::new(),
            csv_file_name: "weekly.csv".to_string(),
            read_at: "2026-10-08T08:00:00Z".to_string(),
            section: ReportSection {
                kind: "summary".to_string(),
                group_id: None,
                name: "Platform [click](https://evil.example) <!channel>".to_string(),
                total: 500.0,
                previous_total: 400.0,
                groups: None,
                unallocated: None,
                rises: vec![ReportLine {
                    key: "svc".to_string(),
                    name: "EC2 **<!here>** [x](https://evil.example)".to_string(),
                    amount: 500.0,
                    previous_amount: 400.0,
                }],
                falls: Vec::new(),
                budgets: Vec::new(),
                unusual_days: Vec::new(),
                savings: None,
                commitments: None,
            },
            other_currencies: Vec::new(),
            converted_currencies: Vec::new(),
        };
        let text = write_report(&content, &ServerTranslator::for_reader(Some("en")));
        let joined = text.chat_lines.join("\n");
        assert!(joined.contains("\\[click\\]"), "{joined}");
        assert!(joined.contains("\\[x\\]"), "{joined}");
        assert!(!joined.contains("<!channel>"), "{joined}");
        assert!(!joined.contains("<!here>"), "{joined}");
    }
}
