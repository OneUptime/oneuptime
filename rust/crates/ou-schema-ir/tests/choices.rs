//! The list of a field's choices holds every word OneUptime itself gives the field (#20558).
//!
//! What a person writes is held to that list, and the API reference, Terraform and the MCP server
//! name its words. A default or a word of the server's own that the list lacks is refused as soon
//! as somebody gives it to another record, and is described nowhere.
//!
//! The server's words are found where its code says them outright: in a function that names a
//! table, a word beside the name of one of that table's fields, in JSON, in a map of columns or in
//! SQL.

mod sources;

use ou_schema_ir::{find_pg_table, pg_tables, PgTableDescriptor};
use sources::{server_files, without_tests};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::ops::Range;

type TestResult = Result<(), Box<dyn Error>>;

/// Words that stand beside a field's name and are no value of it: the function, from its crate on,
/// the words, and what they are.
const ANOTHER_THING: &[(&str, &[&str], &str)] = &[
    (
        "ou-ai/src/auto_remediation/mcp_changes.rs make",
        &["Failed", "Running", "Skipped", "Succeeded"],
        "How a call of the plan went, in the plan's JSON.",
    ),
    (
        "ou-ai/src/run_queue/turns.rs take_turns",
        &["queued"],
        "The status of a job of the queue.",
    ),
    (
        "ou-app/src/data_migration_domain/repairs/record_actors.rs kinds",
        &["APIKey", "MCPOAuth", "MasterAPIKey"],
        "Words of earlier releases, which it replaces.",
    ),
    (
        "ou-db-pg/src/project_reference_json.rs parsed_list",
        &["App Platforms Environment", "app", "service"],
        "What a cost group's rule can compare, and how it is called.",
    ),
    (
        "ou-domain-platform/src/security_data/playbook_routes.rs apply_pg_playbook_undo_cas",
        &["Undone"],
        "The status of a step, in the run's JSON.",
    ),
    (
        "ou-domain-platform/src/security_playbook_decision.rs decide_step",
        &["Pending"],
        "The status of a step, in the run's JSON.",
    ),
    (
        "ou-mcp/src/toolbox/ai_only/mod.rs named",
        &["search"],
        "An argument of a tool.",
    ),
    (
        "ou-setup/src/migrations_pre17/postgres_early.rs rename_rule_type_in_user_notification_rule",
        &["When incident is created during on call"],
        "The first releases' word, which it replaces.",
    ),
    (
        "ou-workers/src/executors/code_fix_queue.rs fail_orphaned_queued_runs",
        &["Scheduled"],
        "A word of earlier releases, which it replaces.",
    ),
];

/// The name `text` starts with.
fn name_at(text: &str) -> &str {
    let end = text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    &text[..end.unwrap_or(text.len())]
}

/// The functions of `code`: the name of each, and what stands from it to the next one.
fn functions(code: &str) -> Vec<(&str, &str)> {
    let is_head = |at: usize| {
        let line = code[..at].rsplit('\n').next().unwrap_or_default();
        line.split_whitespace().all(|word| {
            word.starts_with("pub") || word.ends_with(')') || ["async", "const"].contains(&word)
        })
    };
    let starts: Vec<usize> = (code.match_indices("fn "))
        .filter(|&(at, _)| is_head(at))
        .map(|(at, head)| at + head.len())
        .collect();
    let ends = starts.iter().skip(1).copied().chain([code.len()]);
    (starts.iter().zip(ends))
        .map(|(&start, end)| (name_at(&code[start..]), &code[start..end]))
        .collect()
}

/// Where the raw strings of `code` are, which its statements stand in.
fn raw_strings(code: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(start) = code[from..].find("r#\"").map(|start| from + start) {
        let end = code[start..].find("\"#");
        let end = end.map_or(code.len(), |end| start + end);
        found.push(start..end);
        from = end;
    }
    found
}

/// The names in quotes in `code`, of strings and in SQL, each with what follows it: nothing for one
/// in a statement's list of columns.
fn names_in_quotes(code: &str) -> Vec<(&str, &str)> {
    let statements = raw_strings(code);
    code.match_indices('"')
        .filter_map(|(at, quote)| {
            let text = &code[at + quote.len()..];
            let name = name_at(text);
            let after = &text[name.len()..];
            let after = after
                .strip_prefix('\\')
                .unwrap_or(after)
                .strip_prefix('"')?;
            let is_listed =
                after.starts_with(',') && statements.iter().any(|raw| raw.contains(&at));
            let after = if is_listed { "" } else { after };
            (!name.is_empty()).then_some((name, after))
        })
        .collect()
}

/// What follows the one of `starts` that `text` starts with, or all of it.
fn behind_any<'a>(starts: &[&str], text: &'a str) -> &'a str {
    let behind = starts.iter().find_map(|start| text.strip_prefix(start));
    behind.unwrap_or(text)
}

/// The word given to a field by what follows its name: `: "word"` in JSON,
/// `.to_string(), json!("word")` in a map of columns, ` = 'word'` in SQL. A text to fill in or a
/// piece of SQL is no word.
fn word_given(after: &str) -> Option<&str> {
    let (word, _) = if let Some(sql) = after.strip_prefix(" = '") {
        sql.split_once('\'')?
    } else {
        let after = behind_any(&[".to_string()", ".to_owned()", ".into()"], after);
        let value = after.strip_prefix([':', ','])?.trim_start();
        let value = behind_any(&["json!(", "Value::String("], value);
        value.strip_prefix('"')?.split_once('"')?
    };
    (!word.is_empty() && !word.contains(['\\', '\n', '{', '\''])).then_some(word)
}

/// The words the server gives the fields that have a list.
#[derive(Default)]
struct Given {
    /// The fields that are given a word of their list, as `Table.field`.
    fields: BTreeSet<String>,
    /// The words outside the list, by the function they are in.
    unlisted: BTreeMap<String, BTreeSet<String>>,
}

impl Given {
    /// Reads the code of `file`; `columns` are the names of every table's columns.
    fn read(&mut self, file: &str, code: &str, columns: &BTreeSet<&str>) {
        for (function, code) in functions(code) {
            let names = names_in_quotes(code);
            let named: BTreeSet<&str> = names.iter().map(|&(name, _)| name).collect();
            let tables: Vec<&PgTableDescriptor> =
                named.into_iter().filter_map(find_pg_table).collect();
            for (field, after) in names {
                let lists: Vec<(&str, &[&str])> = (tables.iter())
                    .filter_map(|table| {
                        let choices = table.find_column(field)?.values_it_takes();
                        (!choices.is_empty()).then_some((table.table_name, choices))
                    })
                    .collect();
                // A list of columns or tables, and a heading over the field, give it nothing.
                let word = word_given(after).filter(|word| {
                    !columns.contains(word)
                        && find_pg_table(word).is_none()
                        && !word.eq_ignore_ascii_case(field)
                });
                let Some(word) = word.filter(|_| !lists.is_empty()) else {
                    continue;
                };
                let known: Vec<String> = (lists.iter())
                    .filter(|(_, choices)| choices.contains(&word))
                    .map(|(table, _)| format!("{table}.{field}"))
                    .collect();
                if known.is_empty() {
                    let words = self.unlisted.entry(format!("{file} {function}"));
                    words.or_default().insert(word.to_string());
                }
                self.fields.extend(known);
            }
        }
    }
}

fn names_of_columns() -> BTreeSet<&'static str> {
    let columns = pg_tables().iter().flat_map(PgTableDescriptor::columns);
    columns.map(|column| column.name).collect()
}

#[test]
fn every_default_is_a_choice_of_its_field() {
    let mut defaults = 0;
    for table in pg_tables() {
        for column in table.columns() {
            let choices = column.values_it_takes();
            // The reference has its default as JSON: a word in quotes.
            let documented = column.documented_default.map(|word| word.trim_matches('"'));
            for default in [column.default_value, documented].into_iter().flatten() {
                let field = format!("{}.{}", table.table_name, column.name);
                assert!(
                    choices.is_empty() || choices.contains(&default),
                    "{field} is {default} by itself, which is none of {choices:?}"
                );
                defaults += usize::from(!choices.is_empty());
            }
        }
    }
    assert!(defaults > 300, "only {defaults} defaults were found");
}

#[test]
fn every_word_the_server_gives_a_field_is_a_choice_of_it() -> TestResult {
    let columns = names_of_columns();
    let mut given = Given::default();
    for (file, path) in server_files()? {
        let code = without_tests(&std::fs::read_to_string(path)?);
        given.read(&file, &code, &columns);
    }
    let known: BTreeMap<String, BTreeSet<String>> = (ANOTHER_THING.iter())
        .map(|(function, words, _)| {
            let words = words.iter().map(ToString::to_string).collect();
            ((*function).to_string(), words)
        })
        .collect();
    assert_eq!(
        given.unlisted, known,
        "Name the word in the model's `allowedValues`, or say in ANOTHER_THING what it is; take \
         out of it what the code no longer says."
    );
    let fields = given.fields.len();
    assert!(fields > 150, "only {fields} fields were found");
    Ok(())
}

#[test]
fn a_word_is_found_however_the_code_gives_it() {
    let source = r##"
const TABLE: &str = "IncidentReminderRule";

pub(crate) async fn make(name: &str) -> Value {
    let table = "IncidentReminderRule";
    let columns = ["stopRemindersOnState", "reminderTarget", "name"];
    json!({ "stopRemindersOnState": "Resolved", "reminderTarget": "Everyone", "name": "Own" })
}

fn change(data: &mut PgRow) {
    let table = find_table("IncidentReminderRule");
    data.insert("stopRemindersOnState".to_string(), json!("Whenever"));
    data.insert("reminderTarget".into(), json!(target));
}

pub fn repair() -> &'static str {
    r#"UPDATE "IncidentReminderRule" SET "stopRemindersOnState" = 'Acknowledged'
       WHERE "stopRemindersOnState" = 'Never'"#
}

fn columns() -> &'static str {
    r#"INSERT INTO "IncidentReminderRule" ("stopRemindersOnState", "aNewColumn") VALUES ($1, $2)"#
}

fn without_its_table() -> Value {
    json!({ "stopRemindersOnState": "Sometimes" })
}
"##;
    let mut given = Given::default();
    given.read("rules.rs", source, &names_of_columns());
    let fields: Vec<&str> = given.fields.iter().map(String::as_str).collect();
    assert_eq!(fields, ["IncidentReminderRule.stopRemindersOnState"]);
    let unlisted: Vec<(&str, Vec<&str>)> = (given.unlisted.iter())
        .map(|(function, words)| {
            (
                function.as_str(),
                words.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        unlisted,
        [
            ("rules.rs change", vec!["Whenever"]),
            ("rules.rs make", vec!["Everyone"]),
            ("rules.rs repair", vec!["Never"]),
        ]
    );
}
