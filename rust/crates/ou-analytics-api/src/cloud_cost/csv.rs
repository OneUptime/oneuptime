//! Cloud costs as CSV (`Types/Cloud/CloudCostCsv`): the files Costs'
//! Download CSV gives, the API and the CLI answer with `--csv`, and a
//! scheduled report attaches - so a file finance pulls from a script is
//! byte for byte the one the page gives.
//!
//! Every field is quoted, its quotes doubled, and a text that starts as a
//! spreadsheet formula would ("=", "+", "-", "@", a tab or a return) starts
//! with an apostrophe instead. A figure is a figure: a credit's -60 is no
//! formula.

use super::allocation::Allocation;
use super::breakdown::{ComparedRest, ComparedShare, Dimension, Rest, RestKind, Share};
use super::numbers::{js_number_text, js_round};
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

/// A field of a CSV row: a text, or a figure.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// A text, quoted and defused.
    Text(String),
    /// A figure, as JavaScript writes it.
    Number(f64),
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::Text(text.to_string())
    }
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<f64> for Cell {
    fn from(figure: f64) -> Self {
        Self::Number(figure)
    }
}

/// Whether `text` would start a spreadsheet formula.
pub fn starts_a_formula(text: &str) -> bool {
    text.starts_with(['=', '+', '-', '@', '\t', '\r'])
}

/// A CSV field (`toCloudCostCsvField`): quoted, its quotes doubled, a
/// formula's lead character defused.
pub fn csv_field(cell: &Cell) -> String {
    let text = match cell {
        Cell::Number(figure) => js_number_text(*figure),
        Cell::Text(text) if starts_a_formula(text) => format!("'{text}"),
        Cell::Text(text) => text.clone(),
    };
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// Rows as a CSV file: a line each, the last one ended too (`toCloudCostCsv`).
pub fn to_csv(rows: &[Vec<Cell>]) -> String {
    let lines: Vec<String> = rows
        .iter()
        .map(|row| row.iter().map(csv_field).collect::<Vec<_>>().join(","))
        .collect();
    format!("{}\n", lines.join("\n"))
}

/// A figure as a CSV holds it: to the hundredth of a cent, never "-0"
/// (`toCloudCostCsvAmount`).
pub fn csv_amount(amount: f64) -> f64 {
    let amount = if amount.is_finite() { amount } else { 0.0 };
    let rounded = js_round(amount * 10_000.0) / 10_000.0;
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

/// The change from one figure to the next, in percent; `None` from
/// nothing (`getCloudCostAllocationChange`).
pub fn allocation_change(current: f64, previous: Option<f64>) -> Option<f64> {
    let previous = previous?;
    if previous.abs() < 0.005 {
        return None;
    }
    Some((current - previous) / previous.abs() * 100.0)
}

/// A change in percent, to one decimal - "" when there is nothing to
/// compare with.
fn change_percent(current: f64, previous: f64) -> Cell {
    allocation_change(current, Some(previous)).map_or_else(
        || Cell::from(""),
        |change| Cell::Number(js_round(change * 10.0) / 10.0),
    )
}

/// What a breakdown's CSV says around its figures.
#[derive(Debug, Clone, Copy)]
pub struct CsvContext<'a> {
    /// What it is broken down by.
    pub dimension: Dimension,
    /// The first and last day read, "2026-11-01".
    pub start: &'a str,
    /// The last day read.
    pub last_day: &'a str,
    /// The currency of its figures.
    pub currency: &'a str,
    /// billed, amortized or net.
    pub basis: Option<&'a str>,
    /// The tag broken down by, for a breakdown by tag.
    pub tag_key: Option<&'a str>,
    /// Each share's name as the page shows it, by its key.
    pub names: &'a HashMap<String, String>,
}

/// What a share is called in a CSV: its name, or for a share with no key
/// what the page calls it, or its key.
pub fn share_name(key: &str, context: &CsvContext<'_>) -> String {
    if let Some(name) = context.names.get(key).filter(|name| !name.is_empty()) {
        return name.clone();
    }
    if key.is_empty() {
        return match context.dimension {
            Dimension::Region => "No Region",
            Dimension::ResourceId => "Not billed to a resource",
            Dimension::Service => "Unnamed service",
            _ => "",
        }
        .to_string();
    }
    key.to_string()
}

/// A breakdown as a CSV (`toCloudCostBreakdownCsv`): one row per share,
/// then a row for each part of the rest, with no key.
pub fn breakdown_csv(shares: &[Share], rest: &[Rest], context: &CsvContext<'_>) -> String {
    let is_tag = context.dimension == Dimension::Tag;
    let mut header: Vec<Cell> = vec![context.dimension.csv_column().into(), "key".into()];
    if is_tag {
        header.push("tag_key".into());
    }
    for column in [
        "period_start",
        "period_end",
        "currency",
        "cost_basis",
        "amount",
    ] {
        header.push(column.into());
    }
    let mut rows = vec![header];
    let mut row = |name: String, key: &str, amount: f64| {
        let mut cells: Vec<Cell> = vec![name.into(), key.into()];
        if is_tag {
            cells.push(context.tag_key.unwrap_or_default().into());
        }
        cells.push(context.start.into());
        cells.push(context.last_day.into());
        cells.push(context.currency.into());
        cells.push(context.basis.unwrap_or_default().into());
        cells.push(Cell::Number(csv_amount(amount)));
        rows.push(cells);
    };
    for share in shares {
        row(share_name(&share.key, context), &share.key, share.amount);
    }
    for part in rest {
        row(part.kind.csv_name().to_string(), "", part.amount);
    }
    to_csv(&rows)
}

/// A breakdown against the period before as a CSV (`toCloudCostComparisonCsv`):
/// each row holds both periods' amounts and the change between them.
pub fn comparison_csv(
    shares: &[ComparedShare],
    rest: &[ComparedRest],
    context: &CsvContext<'_>,
    previous_start: &str,
    previous_last_day: &str,
) -> String {
    let is_tag = context.dimension == Dimension::Tag;
    let mut header: Vec<Cell> = vec![context.dimension.csv_column().into(), "key".into()];
    if is_tag {
        header.push("tag_key".into());
    }
    for column in [
        "period_start",
        "period_end",
        "previous_period_start",
        "previous_period_end",
        "currency",
        "cost_basis",
        "amount",
        "previous_amount",
        "change_percent",
    ] {
        header.push(column.into());
    }
    let mut rows = vec![header];
    let mut row = |name: String, key: &str, amount: f64, previous_amount: f64| {
        let mut cells: Vec<Cell> = vec![name.into(), key.into()];
        if is_tag {
            cells.push(context.tag_key.unwrap_or_default().into());
        }
        cells.push(context.start.into());
        cells.push(context.last_day.into());
        cells.push(previous_start.into());
        cells.push(previous_last_day.into());
        cells.push(context.currency.into());
        cells.push(context.basis.unwrap_or_default().into());
        cells.push(Cell::Number(csv_amount(amount)));
        cells.push(Cell::Number(csv_amount(previous_amount)));
        cells.push(change_percent(amount, previous_amount));
        rows.push(cells);
    };
    for share in shares {
        row(
            share_name(&share.key, context),
            &share.key,
            share.amount,
            share.previous_amount,
        );
    }
    for part in rest {
        row(
            part.kind.csv_name().to_string(),
            "",
            part.amount,
            part.previous_amount,
        );
    }
    to_csv(&rows)
}

/// What a cost view's groups are charged as a CSV (`toCloudCostAllocationCsv`): one row per
/// group, with what each total is made of, then what no group takes.
pub fn allocation_csv(allocation: &Allocation) -> String {
    let header = [
        "group",
        "group_id",
        "period_start",
        "currency",
        "cost_basis",
        "total",
        "cloud",
        "line_items",
        "shared_in",
        "shared_out",
    ];
    let mut rows: Vec<Vec<Cell>> = vec![header.into_iter().map(Cell::from).collect()];
    let mut row = |name: &str, id: &str, figures: [f64; 5]| {
        let mut cells: Vec<Cell> = [
            name,
            id,
            &allocation.start,
            &allocation.currency,
            &allocation.basis,
        ]
        .into_iter()
        .map(Cell::from)
        .collect();
        cells.extend(figures.map(Cell::Number));
        rows.push(cells);
    };
    for group in &allocation.groups {
        row(
            &group.name,
            &group.id,
            [
                group.total,
                group.cloud,
                group.line_items,
                group.shared_in,
                group.shared_out,
            ],
        );
    }
    let unallocated = &allocation.unallocated;
    row(
        RestKind::NotInGroup.csv_name(),
        "",
        [
            unallocated.total,
            unallocated.cloud,
            unallocated.line_items,
            0.0,
            0.0,
        ],
    );
    to_csv(&rows)
}

/// A part of a file name: letters, digits and dashes, at most 40 of them
/// (`toCloudCostFileNamePart`).
pub fn file_name_part(value: &str) -> String {
    let folded: String = value
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect::<String>()
        .to_lowercase();
    let mut dashed = String::with_capacity(folded.len());
    let mut in_run = false;
    for c in folded.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            dashed.push(c);
            in_run = false;
        } else if !in_run {
            dashed.push('-');
            in_run = true;
        }
    }
    let trimmed: String = dashed.trim_matches('-').chars().take(40).collect();
    trimmed.trim_end_matches('-').to_string()
}

/// What a downloaded file is called (`getCloudCostFileName`).
#[derive(Debug, Clone, Copy, Default)]
pub struct FileName<'a> {
    /// "cloud-costs", "cloud-costs-focus-1.2".
    pub what: &'a str,
    /// How it is broken down.
    pub dimension: Option<Dimension>,
    /// The tag, for a breakdown by tag.
    pub tag_key: Option<&'a str>,
    /// The cost view, for a breakdown by group.
    pub view_name: Option<&'a str>,
    /// The account it is over, when it is over one.
    pub account_name: Option<&'a str>,
    /// Its cost basis.
    pub basis: Option<&'a str>,
    /// Its first day.
    pub start: Option<&'a str>,
    /// Its last day.
    pub last_day: Option<&'a str>,
}

impl FileName<'_> {
    /// "cloud-costs-by-service-amortized-2026-11-01-to-2026-11-30.csv".
    pub fn to_file_name(&self) -> String {
        let mut parts: Vec<String> = vec![self.what.to_string()];
        if let Some(dimension) = self.dimension {
            parts.push(format!("by-{}", dimension.csv_column().replace('_', "-")));
            if dimension == Dimension::Tag {
                if let Some(tag_key) = self.tag_key.filter(|key| !key.is_empty()) {
                    parts.push(file_name_part(tag_key));
                }
            }
            if dimension == Dimension::Group {
                if let Some(view_name) = self.view_name.filter(|name| !name.is_empty()) {
                    parts.push(file_name_part(view_name));
                }
            }
        }
        if let Some(account_name) = self.account_name.filter(|name| !name.is_empty()) {
            parts.push(file_name_part(account_name));
        }
        if let Some(basis) = self.basis.filter(|basis| !basis.is_empty()) {
            parts.push(file_name_part(basis));
        }
        if let (Some(start), Some(last_day)) = (
            self.start.filter(|day| !day.is_empty()),
            self.last_day.filter(|day| !day.is_empty()),
        ) {
            parts.push(if start == last_day {
                start.to_string()
            } else {
                format!("{start}-to-{last_day}")
            });
        }
        let joined: Vec<String> = parts.into_iter().filter(|part| !part.is_empty()).collect();
        format!("{}.csv", joined.join("-"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_is_quoted_and_no_text_runs_as_a_formula() {
        let csv = to_csv(&[
            vec!["=SUM(A1)".into(), "say \"hi\"".into(), Cell::Number(-60.5)],
            vec!["".into(), "@x".into(), Cell::Number(7.0)],
        ]);
        assert_eq!(
            csv,
            "\"'=SUM(A1)\",\"say \"\"hi\"\"\",\"-60.5\"\n\"\",\"'@x\",\"7\"\n"
        );
        assert_eq!(csv_amount(-0.000_01), 0.0);
        assert_eq!(csv_amount(12.345_67), 12.3457);
    }

    #[test]
    fn a_comparison_names_its_columns_and_the_change() {
        let names = HashMap::new();
        let context = CsvContext {
            dimension: Dimension::Tag,
            start: "2026-11-01",
            last_day: "2026-11-30",
            currency: "USD",
            basis: Some("amortized"),
            tag_key: Some("team"),
            names: &names,
        };
        let csv = comparison_csv(
            &[ComparedShare {
                key: "core".to_string(),
                amount: 150.0,
                previous_amount: 100.0,
            }],
            &[ComparedRest {
                kind: RestKind::WithoutTag,
                amount: 20.0,
                previous_amount: 0.0,
            }],
            &context,
            "2026-10-01",
            "2026-10-31",
        );
        assert_eq!(
            csv,
            "\"tag_value\",\"key\",\"tag_key\",\"period_start\",\"period_end\",\"previous_period_start\",\"previous_period_end\",\"currency\",\"cost_basis\",\"amount\",\"previous_amount\",\"change_percent\"\n\
             \"core\",\"core\",\"team\",\"2026-11-01\",\"2026-11-30\",\"2026-10-01\",\"2026-10-31\",\"USD\",\"amortized\",\"150\",\"100\",\"50\"\n\
             \"Without the tag\",\"\",\"team\",\"2026-11-01\",\"2026-11-30\",\"2026-10-01\",\"2026-10-31\",\"USD\",\"amortized\",\"20\",\"0\",\"\"\n"
        );
    }

    #[test]
    fn a_file_is_named_by_what_is_in_it() {
        let name = FileName {
            what: "cloud-costs",
            dimension: Some(Dimension::Tag),
            tag_key: Some("Équipe Ops"),
            basis: Some("amortized"),
            start: Some("2026-11-01"),
            last_day: Some("2026-11-30"),
            ..FileName::default()
        };
        assert_eq!(
            name.to_file_name(),
            "cloud-costs-by-tag-value-equipe-ops-amortized-2026-11-01-to-2026-11-30.csv"
        );
        let focus = FileName {
            what: "cloud-costs-focus-1.2",
            start: Some("2026-11-02"),
            last_day: Some("2026-11-02"),
            ..FileName::default()
        };
        assert_eq!(focus.to_file_name(), "cloud-costs-focus-1.2-2026-11-02.csv");
        assert_eq!(file_name_part("--Prod / EU--"), "prod-eu");

        // Group dimension + view_name + account_name
        let grouped = FileName {
            what: "cloud-costs",
            dimension: Some(Dimension::Group),
            view_name: Some("Platform View"),
            account_name: Some("AWS Prod"),
            ..FileName::default()
        };
        assert_eq!(
            grouped.to_file_name(),
            "cloud-costs-by-cost-group-platform-view-aws-prod.csv"
        );
    }

    #[test]
    fn share_names_csv_amounts_and_allocation_csv_cover_all_branches() {
        use super::super::allocation::read::UnallocatedSpend;
        use super::super::allocation::split::Interval;
        use super::super::allocation::{Allocation, GroupAllocation};

        let names = HashMap::new();
        for (dim, expected) in [
            (Dimension::Region, "No Region"),
            (Dimension::ResourceId, "Not billed to a resource"),
            (Dimension::Service, "Unnamed service"),
            (Dimension::CloudAccountId, ""),
        ] {
            let ctx = CsvContext {
                dimension: dim,
                start: "2026-11-01",
                last_day: "2026-11-30",
                currency: "USD",
                basis: Some("billed"),
                tag_key: None,
                names: &names,
            };
            assert_eq!(share_name("", &ctx), expected);
            assert_eq!(share_name("k1", &ctx), "k1");
        }
        assert_eq!(csv_amount(f64::NAN), 0.0);
        assert_eq!(csv_amount(-0.0), 0.0);
        assert_eq!(csv_field(&Cell::from("=SUM(A1)")), "\"'=SUM(A1)\"");
        assert_eq!(csv_field(&Cell::from(-60.0)), "\"-60\"");

        let allocation = Allocation {
            view_id: "v1".to_string(),
            view_name: "Core".to_string(),
            currency: "USD".to_string(),
            basis: "billed".to_string(),
            interval: Interval::Day,
            start: "2026-11-01".to_string(),
            last_day: "2026-11-30".to_string(),
            previous_start: None,
            previous_last_day: None,
            buckets: vec!["2026-11-01".to_string()],
            cloud: 120.0,
            line_items: 15.0,
            total: 135.0,
            previous_total: None,
            groups: vec![GroupAllocation {
                id: "g1".to_string(),
                name: "Payments".to_string(),
                order: 0,
                is_shared: false,
                split: None,
                team_id: None,
                cloud: 100.0,
                line_items: 10.0,
                shared_in: 5.0,
                shared_out: 0.0,
                total: 115.0,
                previous_total: None,
                series: vec![115.0],
                would_match: None,
                covered_by_group_id: None,
                shared_to: None,
                shared_from: None,
                top_services: None,
                top_resources: None,
                top_accounts: None,
            }],
            unallocated: UnallocatedSpend {
                cloud: 20.0,
                line_items: 5.0,
                total: 25.0,
                previous_total: None,
                series: vec![25.0],
                top_services: Vec::new(),
                top_accounts: Vec::new(),
                top_tag_values: Vec::new(),
                top_owner_teams: Vec::new(),
            },
            read_at: "2026-11-30T00:00:00Z".to_string(),
        };
        let out = allocation_csv(&allocation);
        assert!(out.contains("\"group\",\"group_id\",\"period_start\""));
        assert!(out.contains("\"Payments\",\"g1\",\"2026-11-01\",\"USD\",\"billed\",\"115\",\"100\",\"10\",\"5\",\"0\""));
        let unalloc_label = RestKind::NotInGroup.csv_name();
        assert!(out.contains(&format!(
            "\"{unalloc_label}\",\"\",\"2026-11-01\",\"USD\",\"billed\",\"25\",\"20\",\"5\",\"0\",\"0\""
        )));
    }
}
