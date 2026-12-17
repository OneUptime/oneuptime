//! The incidents and alerts an investigation's report names by number ("incident #12"), which
//! the card links (Node's `resolveInvestigationReferences`): those the viewer may read, with
//! their title and state.

use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::investigation_card::SubjectKind;

/// How many a report links (`DEFAULT_EVENT_REFERENCE_LIMIT`).
const MAX_REFERENCES: usize = 25;
/// The most records one lookup reads (`MAX_REFERENCE_LOOKUP_ROWS`).
const MAX_LOOKUP_ROWS: i64 = 100;
/// The punctuation that may stand between a word and its `#`, and how much of it.
const GAP_PUNCTUATION: &str = ":([*_";
const MAX_GAP_PUNCTUATION: usize = 4;
/// Longer than any word that says what a number is of.
const MAX_WORD_LENGTH: usize = 16;
/// The longest separator of a list of numbers (", and ").
const MAX_SEPARATOR_LENGTH: usize = 16;
/// Words that make a `#12` the number of something that is no incident or alert.
const OTHER_NUMBERINGS: &[&str] = &[
    "maintenance",
    "maintenances",
    "episode",
    "episodes",
    "pr",
    "prs",
    "mr",
    "mrs",
    "pull",
    "request",
    "requests",
    "issue",
    "issues",
    "ticket",
    "tickets",
    "bug",
    "bugs",
    "commit",
    "commits",
    "build",
    "builds",
    "deploy",
    "deploys",
    "deployment",
    "deployments",
    "release",
    "releases",
    "version",
    "versions",
    "run",
    "runs",
    "job",
    "jobs",
    "pipeline",
    "pipelines",
    "step",
    "steps",
    "attempt",
    "attempts",
    "retry",
    "retries",
    "item",
    "items",
    "line",
    "lines",
    "row",
    "rows",
    "port",
    "ports",
    "pod",
    "pods",
    "replica",
    "replicas",
    "node",
    "nodes",
    "shard",
    "shards",
    "worker",
    "workers",
    "instance",
    "instances",
    "page",
    "pages",
    "phase",
    "phases",
    "stage",
    "stages",
    "option",
    "options",
    "rank",
    "priority",
    "no",
    "number",
    "monitor",
    "monitors",
];

/// What the word before a number says it is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    Record(SubjectKind),
    Other,
}

struct Scanned {
    named: Option<Named>,
    number: i32,
    end: usize,
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The word directly before the `#` at `hash`, read past white space and a little punctuation
/// (`readQualifierBefore`).
fn named_before(text: &[char], hash: usize) -> Option<Named> {
    let mut end = hash;
    let mut punctuation = 0;
    while let Some(c) = end.checked_sub(1).and_then(|before| text.get(before)) {
        if !c.is_whitespace() {
            if !GAP_PUNCTUATION.contains(*c) || punctuation == MAX_GAP_PUNCTUATION {
                break;
            }
            punctuation += 1;
        }
        end -= 1;
    }
    if end == hash {
        return None;
    }
    let length = text[..end]
        .iter()
        .rev()
        .take(MAX_WORD_LENGTH + 1)
        .take_while(|c| is_word(**c))
        .count();
    let word: String = text[end - length..end].iter().collect();
    match word.trim_start_matches('_').to_lowercase().as_str() {
        "incident" | "incidents" => Some(Named::Record(SubjectKind::Incident)),
        "alert" | "alerts" => Some(Named::Record(SubjectKind::Alert)),
        other => OTHER_NUMBERINGS.contains(&other).then_some(Named::Other),
    }
}

/// Whether what stands between two numbers makes them one list: ", ", " and ", ", or ".
fn joins_a_list(between: &[char]) -> bool {
    if between.len() > MAX_SEPARATOR_LENGTH {
        return false;
    }
    let between: String = between.iter().collect();
    let space = |c: char| matches!(c, ' ' | '\t' | '\n');
    let is_conjunction =
        |word: &str| word.eq_ignore_ascii_case("and") || word.eq_ignore_ascii_case("or");
    let inner = between.trim_matches(space);
    match inner.strip_prefix(',') {
        Some(rest) => {
            let rest = rest.trim_start_matches(space);
            rest.is_empty() || (is_conjunction(rest) && between.ends_with(space))
        }
        None => is_conjunction(inner) && between.starts_with(space) && between.ends_with(space),
    }
}

/// Every `#12` of one run of text, with what it is a number of (`scanEventReferences`).
fn scan(text: &[char], found: &mut Vec<Scanned>) {
    let first = found.len();
    let mut index = 0;
    while index < text.len() {
        let start = index;
        index += 1;
        if text[start] != '#' {
            continue;
        }
        let digits: String = text[index..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let end = index + digits.len();
        index = end;
        let Some(number) = digits.parse().ok().filter(|_| digits.len() <= 9) else {
            continue;
        };
        let before = start.checked_sub(1).and_then(|before| text.get(before));
        if text.get(end).is_some_and(|c| is_word(*c))
            || before.is_some_and(|c| is_word(*c) || "&/#".contains(*c))
        {
            continue;
        }
        let named = named_before(text, start).or_else(|| {
            let previous = found[first..].last()?;
            previous
                .named
                .filter(|_| joins_a_list(&text[previous.end..start]))
        });
        found.push(Scanned { named, number, end });
    }
}

/// A paragraph without what its code spans hold (`maskInlineCode`). A run of backticks nothing
/// closes is text.
fn without_code(text: &str) -> Vec<char> {
    let chars: Vec<char> = text.chars().collect();
    let run_at = |start: usize| chars[start..].iter().take_while(|c| **c == '`').count();
    let mut out = Vec::with_capacity(chars.len());
    let mut index = 0;
    while index < chars.len() {
        let run = run_at(index);
        if run == 0 {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let mut search = index + run;
        let mut closed = None;
        while search < chars.len() {
            match run_at(search) {
                0 => search += 1,
                length if length == run => {
                    closed = Some(search + length);
                    break;
                }
                length => search += length,
            }
        }
        match closed {
            Some(end) => {
                out.push('\u{FFFC}');
                index = end;
            }
            None => {
                out.extend(&chars[index..index + run]);
                index += run;
            }
        }
    }
    out
}

/// The paragraphs of a report its prose is in: no code block, and nothing from the list of
/// evidence the server writes under it on (`bodyMarkdown`).
fn paragraphs(markdown: &str) -> Vec<String> {
    let lines: Vec<&str> = markdown.lines().collect();
    let end = lines
        .iter()
        .rposition(|line| {
            let line = line.trim();
            line == "**Evidence checked**"
                || line
                    .trim_start_matches(['*', '_'])
                    .starts_with("Investigated automatically by OneUptime AI")
        })
        .map_or(lines.len(), |last| {
            lines[..last]
                .iter()
                .rposition(|line| line.trim() == "**Evidence checked**")
                .unwrap_or(last)
        });
    let mut blocks = vec![String::new()];
    let mut fence: Option<(char, usize)> = None;
    for line in &lines[..end] {
        let marker = line.trim_start().chars().next().unwrap_or(' ');
        let length = line
            .trim_start()
            .chars()
            .take_while(|c| *c == marker)
            .count();
        let is_fence = matches!(marker, '`' | '~') && length >= 3;
        let rest = line.trim_start().trim_start_matches(marker).trim();
        match fence {
            Some((open, opened)) => {
                if is_fence && marker == open && length >= opened && rest.is_empty() {
                    fence = None;
                }
            }
            None if is_fence && !(marker == '`' && rest.contains('`')) => {
                fence = Some((marker, length));
                blocks.push(String::new());
            }
            None if line.trim().is_empty() => blocks.push(String::new()),
            None => {
                if let Some(block) = blocks.last_mut() {
                    block.push_str(line);
                    block.push('\n');
                }
            }
        }
    }
    blocks.retain(|block| block.contains('#'));
    blocks
}

/// The incidents and alerts a report names, in the order it first names them
/// (`extractEventReferences`). A bare `#12` is one of the kind the report is about, unless the
/// report also names 12 as something else.
pub fn referenced_records(markdown: &str, subject: SubjectKind) -> Vec<(SubjectKind, i32)> {
    let mut scanned = Vec::new();
    for block in paragraphs(markdown) {
        scan(&without_code(&block), &mut scanned);
    }
    let mut references: Vec<(SubjectKind, i32)> = Vec::new();
    for reference in &scanned {
        let kind = match reference.named {
            Some(Named::Record(kind)) => kind,
            Some(Named::Other) => continue,
            None => {
                let is_something_else = scanned.iter().any(|other| {
                    other.number == reference.number
                        && other
                            .named
                            .is_some_and(|named| named != Named::Record(subject))
                });
                if is_something_else {
                    continue;
                }
                subject
            }
        };
        if references.len() < MAX_REFERENCES && !references.contains(&(kind, reference.number)) {
            references.push((kind, reference.number));
        }
    }
    references
}

/// The columns a kind of record is numbered by, and its state.
const fn columns(kind: SubjectKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        SubjectKind::Incident => (
            "incidentNumber",
            "incidentNumberWithPrefix",
            "currentIncidentState",
        ),
        SubjectKind::Alert => ("alertNumber", "alertNumberWithPrefix", "currentAlertState"),
    }
}

/// The records of one kind with these numbers the viewer may read, by number. A number two
/// records have is none's.
async fn records(
    service: &PgService,
    project_id: Uuid,
    kind: SubjectKind,
    numbers: &[i32],
    viewer: &InteractionProps,
) -> Result<Vec<(i32, Value)>, DbError> {
    let Some(table) = find_table(kind.table()).filter(|_| !numbers.is_empty()) else {
        return Ok(Vec::new());
    };
    let (number_column, prefixed_column, state_column) = columns(kind);
    let query: Map<String, Value> = [
        ("projectId".to_string(), json!(project_id.to_string())),
        (
            number_column.to_string(),
            json!({ "_type": "Includes", "value": numbers }),
        ),
    ]
    .into_iter()
    .collect();
    let select: Map<String, Value> = [
        ("_id", json!(true)),
        (number_column, json!(true)),
        (prefixed_column, json!(true)),
        ("title", json!(true)),
        (state_column, json!({ "name": true, "color": true })),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect();
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            MAX_LOOKUP_ROWS,
            viewer,
            false,
        )
        .await?;
    let number_of = |row: &Map<String, Value>| -> Option<i32> {
        i32::try_from(row.get(number_column)?.as_i64()?).ok()
    };
    // A colour, or an id, as a plain string or as the API writes one.
    let text = |value: Option<&Value>| -> Option<String> {
        let value = value?;
        value
            .as_str()
            .or_else(|| value.get("value").and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .map(ToString::to_string)
    };
    let mut records = Vec::new();
    for row in &found.rows {
        let (Some(number), Some(id)) = (number_of(row), text(row.get("_id"))) else {
            continue;
        };
        if found
            .rows
            .iter()
            .filter(|other| number_of(other) == Some(number))
            .count()
            > 1
        {
            continue;
        }
        let state = row.get(state_column);
        let mut reference = json!({
            "kind": kind.name(),
            "number": number,
            "id": id,
            "displayNumber": text(row.get(prefixed_column)).unwrap_or_else(|| format!("#{number}")),
            "title": text(row.get("title")).unwrap_or_default(),
        });
        if let Some(name) = text(state.and_then(|state| state.get("name"))) {
            reference["stateName"] = Value::String(name);
        }
        if let Some(color) = text(state.and_then(|state| state.get("color"))) {
            reference["stateColor"] = Value::String(color);
        }
        records.push((number, reference));
    }
    Ok(records)
}

/// What the card links of a report: the incidents and alerts it names that the viewer may
/// read. A lookup that fails links nothing.
pub async fn resolve_references(
    service: &PgService,
    project_id: Uuid,
    subject: SubjectKind,
    markdown: &str,
    viewer: &InteractionProps,
) -> Vec<Value> {
    let named = referenced_records(markdown, subject);
    let mut resolved = Vec::new();
    for kind in [SubjectKind::Incident, SubjectKind::Alert] {
        let numbers: Vec<i32> = named
            .iter()
            .filter(|(of, _)| *of == kind)
            .map(|(_, number)| *number)
            .collect();
        match records(service, project_id, kind, &numbers, viewer).await {
            Ok(records) => resolved.extend(
                records
                    .into_iter()
                    .map(|(number, record)| ((kind, number), record)),
            ),
            // Someone who may not read alerts sees a report without links to them.
            Err(error) => {
                tracing::debug!(%project_id, "AI: no {} of an investigation's report is linked: {error}", kind.name());
            }
        }
    }
    named
        .iter()
        .filter_map(|reference| {
            resolved
                .iter()
                .find(|(of, _)| of == reference)
                .map(|(_, record)| record.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use SubjectKind::{Alert, Incident};

    #[test]
    fn a_number_is_read_with_the_word_before_it() {
        for (report, references) in [
            ("Same as #12.", vec![(Incident, 12)]),
            (
                "Alerts #3, #4 and #5, after **incident** (#2)",
                vec![(Alert, 3), (Alert, 4), (Alert, 5), (Incident, 2)],
            ),
            // Numbers of something else, and text that only looks like a number.
            ("PRs #45, #46 and step #1", vec![]),
            ("a#1 /#2 &#3; ##4 #5a #1234567890", vec![]),
            // 12 is an alert here, so the bare one is not taken for an incident.
            ("alert #12 fired, then #12 kept firing", vec![(Alert, 12)]),
            ("`#7` and\n```\nincident #8\n```\n#9", vec![(Incident, 9)]),
            ("an open ` and #10\n\nthen #11 `", vec![(Incident, 10), (Incident, 11)]),
            // The server's own list of evidence is no prose.
            (
                "Like #6.\n\n**Evidence checked**\n- **[C1]** Incident #99 — 1 row(s)\n\n---\n*Investigated automatically by OneUptime AI — read-only*",
                vec![(Incident, 6)],
            ),
        ] {
            assert_eq!(referenced_records(report, Incident), references, "{report}");
        }
        assert_eq!(referenced_records("#1", Alert), vec![(Alert, 1)]);
        let many: String = (1..60).map(|number| format!("#{number} ")).collect();
        assert_eq!(referenced_records(&many, Alert).len(), MAX_REFERENCES);
    }
}
