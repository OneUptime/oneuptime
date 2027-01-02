//! The probes that check a project's monitors: its own, and those the installation runs for every
//! project (`QueryProbesTool` in `Common/Server/Utils/AI/Toolbox/WorkflowProbeTools.ts`).

use chrono::{DateTime, Utc};
use ou_ai::read_widgets::{Column, ReadLabel, ReadWidget};
use ou_ai::setup_actions::words::Sentence;
use ou_db_pg::{InteractionProps, PgRow};
use serde_json::{json, Map, Value};

use super::super::args::Args;
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::read::{
    ids_of, moment, moment_text, object, part, pg_table, plain, saying_what_is_hidden, value_of,
    Page, Reader,
};
use super::super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::super::shown::{cells_with, figure, named, yes_or_no};
use super::super::ToolOutput;

/// How long a probe is taken to be connected after its last sign of life: the job that writes a
/// probe's status takes it to be disconnected then.
const CONNECTED_FOR_MINUTES: i64 = 3;

/// What whoever may pick a probe for a monitor reads of it. Every signed-in user is shown as much
/// of an installation's probes, and never their key or version.
const COLUMNS: [&str; 4] = ["_id", "name", "description", "lastAlive"];

/// The columns `more` and [`COLUMNS`].
fn select(more: &[&str]) -> Value {
    let columns = COLUMNS.iter().chain(more);
    Value::Object(
        columns
            .map(|column| ((*column).to_owned(), json!(true)))
            .collect(),
    )
}

fn by_name() -> Value {
    json!({ "name": "ASC" })
}

/// The project's own probes, and how many there are: with their version for whoever may read it,
/// without it for whoever may only pick a probe, and none for whoever may do neither, who is
/// checked by the installation's all the same.
async fn own_probes(read: Reader<'_>, page: Page) -> Result<(Vec<PgRow>, u64), ToolError> {
    for more in [&["probeVersion"][..], &[]] {
        match read
            .records("Probe", json!({}), select(more), by_name(), page)
            .await
        {
            Ok(probes) => return Ok((probes, read.count("Probe", Map::new()).await?)),
            Err(error) if error.is_not_allowed() => {}
            Err(error) => return Err(error),
        }
    }
    Ok((Vec::new(), 0))
}

/// The probes the installation runs for every project, and how many there are. They are in no
/// project, so nobody's own read finds them.
async fn installation_probes(read: Reader<'_>, page: Page) -> Result<(Vec<PgRow>, u64), ToolError> {
    let table = pg_table("Probe")?;
    let query = || object(json!({ "isGlobalProbe": true, "projectId": { "_type": "IsNull" } }));
    let root = InteractionProps::root();
    let total = read
        .service
        .count_by(table, query(), None, &root, false)
        .await?
        .count;
    if page.limit == 0 {
        return Ok((Vec::new(), total));
    }
    let found = read
        .service
        .find_by(
            table,
            query(),
            Some(&object(select(&[]))),
            Some(&object(by_name())),
            u64::from(page.skip),
            page.limit,
            &root,
            false,
        )
        .await?;
    Ok((found.rows, total))
}

/// How long ago a probe last said that it is alive; none when it never has.
fn minutes_since_alive(probe: &PgRow, now: DateTime<Utc>) -> Option<i64> {
    let last = plain(probe, "lastAlive").and_then(moment)?;
    Some((now - last).num_minutes().max(0))
}

/// What an answer calls a probe's status (`AI_READ_PROBE_STATUSES`).
const STATUS_NAMES: [(&str, &str); 2] =
    [("connected", "Connected"), ("disconnected", "Disconnected")];

/// The probes under an answer, by whether each is connected.
fn table(rows: &[Row]) -> Option<ReadWidget> {
    let columns = [
        Column::text("name", "Name"),
        Column::text("status", "Status"),
        Column::date("lastAlive", "Last alive"),
        Column::text("probeVersion", "Version"),
        Column::number("monitorsServed", "Monitors"),
        Column::text("isGlobalProbe", "Global"),
    ];
    let cells = cells_with(rows, &columns, |key, value| match key {
        "status" => named(value, &STATUS_NAMES),
        "isGlobalProbe" => yes_or_no(value == json!(true)),
        _ => value.into(),
    });
    let title = Sentence::of("Probes ({{count}})", vec![("count", figure(rows.len()))]);
    let line = Sentence::of(
        "Disconnected = no heartbeat in the last {{minutes}} minutes",
        vec![("minutes", figure(CONNECTED_FOR_MINUTES))],
    );
    (!rows.is_empty()).then(|| ReadWidget::table(&title, &columns, cells).saying(&line))
}

/// `query_probes`: the project's own probes by name, then the installation's: whether each is
/// connected, when it was last alive and how many of the project's monitors it checks.
pub(super) async fn query_probes(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let now = args.now();
    let page = Page::asked(&args, 10, 25);
    let (mut probes, own) = own_probes(read, page).await?;
    let own_shown = probes.len();
    let mut total = own;
    if args.boolean("includeGlobalProbes") != Some(false) {
        // The page goes on with the installation's where the project's own end.
        let rest = Page {
            skip: u32::try_from(u64::from(page.skip).saturating_sub(own)).unwrap_or(u32::MAX),
            limit: page
                .limit
                .saturating_sub(u32::try_from(own_shown).unwrap_or(u32::MAX)),
        };
        let (others, count) = installation_probes(read, rest).await?;
        probes.extend(others);
        total += count;
    }
    let mut hidden = Vec::new();
    let served = part(
        read.count_of_each(
            "MonitorProbe",
            "probeId",
            &ids_of(&probes),
            json!({ "isEnabled": true }),
        )
        .await,
        "how many monitors each probe checks",
        &mut hidden,
    )?;
    let is_connected = |probe: &PgRow| {
        minutes_since_alive(probe, now).is_some_and(|minutes| minutes < CONNECTED_FOR_MINUTES)
    };
    let disconnected = probes.iter().filter(|probe| !is_connected(probe)).count();
    let rows: Vec<Row> = probes
        .iter()
        .enumerate()
        .map(|(at, probe)| {
            vec![
                ("id", value_of(probe, "_id")),
                ("name", value_of(probe, "name")),
                ("description", value_of(probe, "description")),
                (
                    "status",
                    json!(match is_connected(probe) {
                        true => "connected",
                        false => "disconnected",
                    }),
                ),
                ("lastAlive", moment_text(probe, "lastAlive")),
                (
                    "minutesSinceLastAlive",
                    json!(minutes_since_alive(probe, now)),
                ),
                ("probeVersion", value_of(probe, "probeVersion")),
                ("monitorsServed", json!(served.get(at))),
                ("isGlobalProbe", json!(at >= own_shown)),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = saying_what_is_hidden(
        &hidden,
        page.saying_which_rows(rows.len(), total, &result.text),
    );
    let count = Page::count_words(rows.len(), total);
    let label: ReadLabel = match (total > rows.len() as u64, rows.is_empty()) {
        // The Dashboard has no words for one page of them.
        (true, true) => format!("Probes ({count})").into(),
        (true, false) => format!("Probes ({count}, {disconnected} disconnected)").into(),
        (false, true) => Sentence::plain("Probes (0 found)").into(),
        (false, false) => Sentence::of(
            "Probes ({{count}} found, {{disconnected}} disconnected)",
            vec![
                ("count", figure(rows.len())),
                ("disconnected", figure(disconnected)),
            ],
        )
        .into(),
    };
    Ok(ToolOutput::of(result, label, CitationTarget::page("Probes")).showing(table(&rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_is_alive_as_of_its_last_sign_of_life() {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let since = |at: Value| minutes_since_alive(&object(json!({ "lastAlive": at })), now);
        assert_eq!(since(json!("2025-12-31T23:57:01Z")), Some(2));
        assert_eq!(since(json!("2025-12-31T23:57:00Z")), Some(3));
        assert_eq!(since(json!("2025-12-31 22:00:00")), Some(120));
        // A probe whose clock runs ahead is alive now.
        assert_eq!(since(json!("2026-01-01T00:01:00Z")), Some(0));
        assert_eq!(since(Value::Null), None);
    }
}
