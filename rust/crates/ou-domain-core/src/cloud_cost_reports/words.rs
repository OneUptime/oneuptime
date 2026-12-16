//! A cloud cost report in its reader's words (`Types/Cloud/CloudCostReportWords`):
//! its sentences in their language, from the locale files the Dashboard's
//! wording is copied to, so the Reports page's preview and the email read
//! the same. What the clouds and the team wrote - services, accounts,
//! groups, the report's name - reads as written.
//!
//! Its money, dates and percents are written as English writes them
//! ("$4,120", "Nov 16 – 22, 2026", "12%") - as Node's `Intl` writes them in
//! English - in every language: the server has no `Intl` of other
//! languages' figures yet.

use super::content::{BudgetLine, ReportContent, ReportLine};
use ou_analytics_api::cloud_cost::csv::allocation_change;
use ou_analytics_api::cloud_cost::numbers::js_round;
use ou_i18n::ServerTranslator;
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

/// The currencies English writes with a symbol of their own, as `Intl`
/// writes them in English; any other is written by its code and a
/// no-break space.
const CURRENCY_SYMBOLS: [(&str, &str); 22] = [
    ("AUD", "A$"),
    ("BRL", "R$"),
    ("CAD", "CA$"),
    ("CNY", "CN¥"),
    ("EUR", "€"),
    ("GBP", "£"),
    ("HKD", "HK$"),
    ("ILS", "₪"),
    ("INR", "₹"),
    ("JPY", "¥"),
    ("KRW", "₩"),
    ("MXN", "MX$"),
    ("NZD", "NZ$"),
    ("PHP", "₱"),
    ("TWD", "NT$"),
    ("USD", "$"),
    ("VND", "₫"),
    ("XAF", "FCFA\u{a0}"),
    ("XCD", "EC$"),
    ("XCG", "Cg.\u{a0}"),
    ("XOF", "F\u{202f}CFA\u{a0}"),
    ("XPF", "CFPF\u{a0}"),
];

/// `amount` (not negative) to `decimals` places as `Intl` rounds it: its
/// shortest decimal, a half away from zero.
fn intl_fixed(amount: f64, decimals: usize) -> String {
    let shortest = format!("{amount}");
    let (whole, fraction) = shortest.split_once('.').unwrap_or((&shortest, ""));
    let mut digits: Vec<u8> = whole.bytes().map(|b| b - b'0').collect();
    let fraction: Vec<u8> = fraction.bytes().map(|b| b - b'0').collect();
    digits.extend((0..decimals).map(|place| fraction.get(place).copied().unwrap_or(0)));
    if fraction.get(decimals).is_some_and(|digit| *digit >= 5) {
        let mut place = digits.len();
        loop {
            if place == 0 {
                digits.insert(0, 1);
                break;
            }
            place -= 1;
            if digits[place] == 9 {
                digits[place] = 0;
            } else {
                digits[place] += 1;
                break;
            }
        }
    }
    let split = digits.len() - decimals;
    let whole: String = digits[..split]
        .iter()
        .map(|d| char::from(b'0' + d))
        .collect();
    let fraction: String = digits[split..]
        .iter()
        .map(|d| char::from(b'0' + d))
        .collect();
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if decimals == 0 {
        grouped
    } else {
        format!("{grouped}.{fraction}")
    }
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

/// An amount as English writes money (`formatCloudCostMoney`): whole from
/// a thousand ("$4,120"), two decimals below it ("$12.40").
pub fn format_money(amount: f64, currency: &str, whole: bool) -> String {
    let amount = if amount.is_finite() { amount } else { 0.0 };
    let code = if currency.is_empty() { "USD" } else { currency }.to_uppercase();
    let is_whole = whole || amount.abs() >= 1000.0;
    let decimals = if is_whole { 0 } else { 2 };
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        // Intl refuses a code that is no currency's: Node's own fallback.
        return format!("{code} {}", js_to_fixed(amount, decimals));
    }
    let symbol = CURRENCY_SYMBOLS
        .iter()
        .find(|(known, _)| *known == code)
        .map_or_else(
            || format!("{code}\u{a0}"),
            |(_, symbol)| (*symbol).to_string(),
        );
    let sign = if amount.is_sign_negative() { "-" } else { "" };
    format!("{sign}{symbol}{}", intl_fixed(amount.abs(), decimals))
}

fn month_short(month: u32) -> &'static str {
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .get(month.saturating_sub(1) as usize)
    .copied()
    .unwrap_or("")
}

fn month_long(month: u32) -> &'static str {
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ]
    .get(month.saturating_sub(1) as usize)
    .copied()
    .unwrap_or("")
}

fn parse_day(text: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// A day, or two, as English writes dates (`formatCloudCostDays`):
/// "Nov 16, 2026", "Nov 16 – 22, 2026", "Nov 30 – Dec 6, 2026".
pub fn format_days(start: &str, last_day: Option<&str>) -> String {
    use chrono::Datelike;
    let as_stored = match last_day {
        Some(last) if last != start => format!("{start} – {last}"),
        _ => start.to_string(),
    };
    let Some(first) = parse_day(start) else {
        return as_stored;
    };
    let one = |day: chrono::NaiveDate| {
        format!("{} {}, {}", month_short(day.month()), day.day(), day.year())
    };
    let last = match last_day.filter(|last| *last != start) {
        None => return one(first),
        Some(last) => match parse_day(last) {
            Some(last) => last,
            None => return as_stored,
        },
    };
    let dash = "\u{2009}–\u{2009}";
    if first.year() != last.year() {
        return format!("{}{dash}{}", one(first), one(last));
    }
    if first.month() != last.month() {
        return format!(
            "{} {}{dash}{} {}, {}",
            month_short(first.month()),
            first.day(),
            month_short(last.month()),
            last.day(),
            last.year()
        );
    }
    if first.day() == last.day() {
        return one(first);
    }
    format!(
        "{} {}{dash}{}, {}",
        month_short(first.month()),
        first.day(),
        last.day(),
        last.year()
    )
}

/// A month, "2026-11", as English writes it: "November 2026" (`formatCloudCostMonth`).
pub fn format_month(month: &str) -> String {
    use chrono::Datelike;
    parse_day(&format!("{month}-01")).map_or_else(
        || month.to_string(),
        |day| format!("{} {}", month_long(day.month()), day.year()),
    )
}

/// A percent as English writes it: whole, its size alone ("12%").
pub fn format_percent(value: f64) -> String {
    let value = value.abs();
    if !value.is_finite() {
        return format!("{value}%");
    }
    format!("{}%", js_round(value) + 0.0)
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
    let percent = format_percent(change);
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

fn delta_text(line: &ReportLine, currency: &str) -> String {
    let delta = line.amount - line.previous_amount;
    let money = format_money(delta.abs(), currency, false);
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

fn budget_value(line: &BudgetLine, money: &dyn Fn(f64) -> String) -> String {
    if line.amount > 0.0 {
        format_percent((line.spent / line.amount) * 100.0)
    } else {
        money(line.spent)
    }
}

fn row_line(row: &TextRow) -> String {
    match &row.hint {
        Some(hint) => format!("- {}: {} ({hint})", row.name, row.value),
        None => format!("- {}: {}", row.name, row.value),
    }
}

/// Everything a report says, in the reader's words (`writeCloudCostReport`):
/// what the email, the chat message and a phone's line are made of.
pub fn write_report(content: &ReportContent, translator: &ServerTranslator) -> ReportText {
    let section = &content.section;
    let currency = content.currency.as_str();
    let money = |amount: f64| format_money(amount, currency, false);
    let days = |start: &str, end: &str| format_days(start, Some(end));
    let start_text = format_days(&content.start, None);
    let end_text = format_days(&content.last_day, None);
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
    if let Some(budget) = section.budgets.first() {
        let whole = budget.amount.fract() == 0.0;
        stats.push(Stat {
            label: translator.translate_text(REPORT_BUDGET),
            value: budget_value(budget, &money),
            hint: Some(translator.translate_template(
                REPORT_BUDGET_LINE,
                &[
                    ("spent", &money(budget.spent)),
                    ("amount", &format_money(budget.amount, currency, whole)),
                    ("month", &format_month(&budget.month)),
                ],
            )),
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
            value: covered.map_or_else(
                || translator.translate_text(REPORT_NO_COMMITMENTS),
                format_percent,
            ),
            hint: used.map(|used| {
                translator.translate_template(
                    REPORT_COMMITMENTS_USED,
                    &[("percent", &format_percent(used))],
                )
            }),
        });
    }

    let line_row = |line: &ReportLine| TextRow {
        name: line.name.clone(),
        value: money(line.amount),
        hint: Some(delta_text(line, currency)),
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
    if section.budgets.len() > 1 {
        sections.push(TextSection {
            title: translator.translate_text(REPORT_BUDGET),
            rows: section
                .budgets
                .iter()
                .map(|line| TextRow {
                    name: line.name.clone(),
                    value: budget_value(line, &money),
                    hint: Some(translator.translate_template(
                        REPORT_BUDGET_LINE,
                        &[
                            ("spent", &money(line.spent)),
                            ("amount", &money(line.amount)),
                            ("month", &format_month(&line.month)),
                        ],
                    )),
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
                        name: format!("{} · {what}", format_days(&day.day, None)),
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
        format!("**{lead}**"),
        format!("{total_label}: **{total}**{change_suffix}"),
    ];
    for stat in &stats {
        chat_lines.push(match &stat.hint {
            Some(hint) => format!("{}: {} ({hint})", stat.label, stat.value),
            None => format!("{}: {}", stat.label, stat.value),
        });
    }
    for text_section in sections.iter().take(2) {
        chat_lines.push(String::new());
        chat_lines.push(format!("**{}**", text_section.title));
        chat_lines.extend(text_section.rows.iter().take(5).map(row_line));
    }
    let period_days = days(&content.start, &content.last_day);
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
mod tests {
    use super::*;

    #[test]
    fn money_is_written_as_intl_writes_it_in_english() {
        assert_eq!(format_money(4120.4, "usd", false), "$4,120");
        assert_eq!(format_money(12.4, "USD", false), "$12.40");
        assert_eq!(format_money(-1234.5, "EUR", false), "-€1,235");
        assert_eq!(format_money(1.005, "USD", false), "$1.01");
        assert_eq!(format_money(2.675, "USD", false), "$2.68");
        assert_eq!(format_money(999.995, "USD", false), "$1,000.00");
        assert_eq!(format_money(0.125, "GBP", false), "£0.13");
        assert_eq!(format_money(12.0, "CHF", true), "CHF\u{a0}12");
        assert_eq!(
            format_money(1234.0, "XOF", false),
            "F\u{202f}CFA\u{a0}1,234"
        );
        assert_eq!(format_money(f64::NAN, "", false), "$0.00");
        assert_eq!(format_money(-0.0, "USD", false), "-$0.00");
        assert_eq!(format_money(2.5, "US", false), "US 2.50");
        assert_eq!(
            format_money(1e21, "USD", false),
            "$1,000,000,000,000,000,000,000"
        );
    }

    #[test]
    fn days_and_months_are_written_as_intl_writes_them_in_english() {
        assert_eq!(format_days("2026-11-16", None), "Nov 16, 2026");
        assert_eq!(
            format_days("2026-11-16", Some("2026-11-16")),
            "Nov 16, 2026"
        );
        assert_eq!(
            format_days("2026-11-16", Some("2026-11-22")),
            "Nov 16\u{2009}–\u{2009}22, 2026"
        );
        assert_eq!(
            format_days("2026-11-30", Some("2026-12-06")),
            "Nov 30\u{2009}–\u{2009}Dec 6, 2026"
        );
        assert_eq!(
            format_days("2026-12-28", Some("2027-01-03")),
            "Dec 28, 2026\u{2009}–\u{2009}Jan 3, 2027"
        );
        assert_eq!(format_month("2026-11"), "November 2026");
        assert_eq!(format_percent(12.5), "13%");
        assert_eq!(format_percent(-0.4), "0%");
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
    }
}
