//! The tables Data Observability watches: whether one is fresh, and what it is built from and
//! what is built from it (`GetDataTableFreshnessTool` and `GetDataTableLineageTool` in
//! `Common/Server/Utils/AI/Toolbox/DataObservabilityTools.ts`). The platform answers both, as it
//! answers the Dashboard's pages and an MCP client.

use ou_ai::setup_actions::words::{text as said, Sentence};
use ou_ai::shared_tool_reads::{TableAnswer, TablesAsked};

use super::super::args::Args;
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::read::Reader;
use super::super::serialize::serialize_text;
use super::super::shown::figure;
use super::super::ToolOutput;

/// How `args` name the table asked about.
fn table_named<'a>(args: &Args<'a>) -> Result<&'a str, ToolError> {
    args.string("table").ok_or_else(|| {
        ToolError::bad_data("table is required: a table's schema.table key, its name, or its ID.")
    })
}

/// The tables called `reference`, asked about as `read`'s caller.
fn asked<'a>(
    read: Reader<'a>,
    reference: &'a str,
    args: &Args<'_>,
) -> Result<TablesAsked<'a>, ToolError> {
    Ok(TablesAsked {
        service: read.service,
        pool: read
            .pool
            .ok_or_else(|| ToolError::bad_data("The project's database is not reachable."))?,
        project_id: read.project_uuid()?,
        props: &read.caller.props,
        reference,
        now: args.now(),
    })
}

/// What a reference that names no watched table is answered: other tables of the project that the
/// caller may not read are never told of.
fn none_is_called(reference: &str) -> String {
    format!(
        "No table Data Observability watches is called \"{reference}\". Data Observability watches the tables of the databases connected to it: list them under Data Observability > Tables."
    )
}

/// `get_data_table_freshness`: whether each table of a name is fresh, by its own rhythm, with its
/// open alerts and the pipelines that write it.
pub(super) async fn get_data_table_freshness(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let reference = table_named(&args)?;
    let answers = read
        .platform()?
        .table_freshness(asked(read, reference, &args)?)
        .await?;
    let text = match answers.as_slice() {
        [] => none_is_called(reference),
        [only] => only.answer.clone(),
        several => {
            let lines: Vec<String> = several
                .iter()
                .map(|table| format!("- {}", table.answer))
                .collect();
            format!(
                "{} watched tables are called \"{reference}\":\n{}",
                several.len(),
                lines.join("\n")
            )
        }
    };
    let label = match answers.as_slice() {
        [only] => Sentence::of("Data table {{table}}", vec![("table", said(&only.table))]),
        _ => Sentence::of(
            "Data tables called \"{{reference}}\" - {{count}} found",
            vec![
                ("reference", said(reference)),
                ("count", figure(answers.len())),
            ],
        ),
    };
    let result = serialize_text(&text, answers.len());
    Ok(ToolOutput::of(
        result,
        label,
        page_of("DataTableView", &answers),
    ))
}

/// `get_data_table_lineage`: what each table of a name is built from and what is built from it,
/// some steps each way, with how each of them is now.
pub(super) async fn get_data_table_lineage(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let reference = table_named(&args)?;
    let answers = read
        .platform()?
        .table_lineage(asked(read, reference, &args)?, args.raw("depth"))
        .await?;
    let text = match answers.as_slice() {
        [] => none_is_called(reference),
        [only] => only.answer.clone(),
        several => {
            let texts: Vec<&str> = several.iter().map(|table| table.answer.as_str()).collect();
            format!(
                "{} watched tables are called \"{reference}\". The lineage of each:\n\n{}",
                several.len(),
                texts.join("\n\n")
            )
        }
    };
    let label = match answers.as_slice() {
        [only] => Sentence::of("Lineage of {{name}}", vec![("name", said(&only.table))]),
        _ => Sentence::of(
            "Lineage of tables called \"{{reference}}\" - {{count}} found",
            vec![
                ("reference", said(reference)),
                ("count", figure(answers.len())),
            ],
        ),
    };
    let result = serialize_text(&text, answers.len());
    Ok(ToolOutput::of(
        result,
        label,
        page_of("DataTableLineageView", &answers),
    ))
}

/// The page of `kind` of the one table an answer is about; none for several, or for none.
fn page_of(kind: &'static str, answers: &[TableAnswer]) -> Option<CitationTarget> {
    match answers {
        [only] => Some(CitationTarget::page(kind).with("dataAssetId", &only.data_asset_id)),
        _ => None,
    }
}
