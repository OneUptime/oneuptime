//! The lists of names in this crate name what the schema has (#18342): a wrong name there matches
//! nothing, and what the list is for does not happen, without a word.
//!
//! Each entry of a list of tables names a table, and each other name in it is a column or a
//! relation of that table, or of another one in the entry.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use ou_schema_ir::{ch_tables, pg_tables};

use super::sources::{line_of, literals, sources_of};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The lists that hold other words beside the names.
const WITH_OTHER_WORDS: [&str; 14] = [
    // The names of indexes
    "HOST_MERGE_SPECS",
    "RESPONDER_UNIQUE_SPECS",
    // Fields of what a column holds
    "CLOUD_COST_ID_FIELDS",
    "CLOUD_COST_RULE_FIELDS",
    "ENCRYPTED_FIELDS",
    "PART_KEYS",
    "STEP_REFERENCE_SETTINGS",
    "SUBJECTS",
    // The columns and relations of a table that the entry does not name
    "AFFECTED_RESOURCE_RELATIONS",
    "JOIN_COLUMNS_NAMED_BY_NODE",
    // What a person, an address or a query calls it
    "CUSTOM_FIELD_RECORD_KINDS",
    "LINK_TABLE_RELATIONS",
    "PROJECT_REFERENCE_TABLES",
    // What the schema has no more
    "RETIRED_COLUMNS",
];

/// The names in `text`: itself, or both in `Table.column`. None when it is something else.
fn names_in(text: &str) -> Vec<&str> {
    let is_name = |name: &&str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let names: Vec<&str> = text.split('.').collect();
    if names.iter().all(is_name) {
        names
    } else {
        Vec::new()
    }
}

/// The names in an entry of a list, each with its line.
type Entry = Vec<(usize, String)>;

/// The entries of the list whose bracket opens at `at`, without those that hold no name.
fn entries_at(source: &str, literals: &[(Range<usize>, Cow<str>)], mut at: usize) -> Vec<Entry> {
    let first = literals.partition_point(|(quotes, _)| quotes.start < at);
    let mut texts = literals[first..].iter().peekable();
    let (mut entries, mut depth) = (vec![Entry::new()], 0_usize);
    while let Some(next) = source[at..].chars().next() {
        if let Some((quotes, text)) = texts.next_if(|(quotes, _)| quotes.start == at) {
            let line = line_of(source, at);
            let names = names_in(text).into_iter();
            if let Some(entry) = entries.last_mut() {
                entry.extend(names.map(|name| (line, name.to_string())));
            }
            at = quotes.end;
            continue;
        }
        match next {
            '/' if source[at..].starts_with("//") => {
                at += source[at..].find('\n').unwrap_or(source.len() - at);
                continue;
            }
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth -= 1,
            ',' if depth == 1 => entries.push(Entry::new()),
            _ => {}
        }
        if depth == 0 {
            break;
        }
        at += next.len_utf8();
    }
    entries.retain(|entry| !entry.is_empty());
    entries
}

/// The constants of `source` that are lists of names, each with its entries.
fn lists_of(source: &str) -> Vec<(&str, Vec<Entry>)> {
    let literals = literals(source);
    let mut lists = Vec::new();
    for word in ["const ", "static "] {
        for (at, _) in source.match_indices(word) {
            let Some((name, rest)) = source[at + word.len()..].split_once(": ") else {
                continue;
            };
            let value = rest.split_once('=').map_or("", |(_, value)| value);
            let value = value.trim_start_matches([' ', '\n', '&']);
            if !names_in(name).is_empty() && value.starts_with('[') {
                let at = source.len() - value.len();
                lists.push((name, entries_at(source, &literals, at)));
            }
        }
    }
    lists.retain(|(_, entries)| !entries.is_empty());
    lists
}

/// The names of a schema.
struct Schema {
    /// The columns and relations of each table
    tables: BTreeMap<String, BTreeSet<String>>,
    /// The columns and relations of all tables
    columns: BTreeSet<String>,
}

impl Schema {
    fn of(names: impl IntoIterator<Item = (String, String)>) -> Self {
        let (mut tables, mut columns) = (BTreeMap::<_, BTreeSet<_>>::new(), BTreeSet::new());
        for (table, column) in names {
            tables.entry(table).or_default().insert(column.clone());
            columns.insert(column);
        }
        Self { tables, columns }
    }

    /// The names in `list` that the schema does not have, or not in the table they stand with.
    /// `None` for a list of something else: less than half of it are names of the schema.
    fn unknown<'a>(&self, list: &'a [Entry]) -> Option<Vec<&'a (usize, String)>> {
        let is_table = |(_, name): &&(usize, String)| self.tables.contains_key(name);
        let with_table = list
            .iter()
            .filter(|entry| entry.iter().any(|name| is_table(&name)));
        if with_table.count() * 2 >= list.len() {
            let unknown = list.iter().flat_map(|entry| {
                let tables = entry.iter().filter_map(|(_, name)| self.tables.get(name));
                let own: BTreeSet<&String> = tables.flatten().collect();
                let others = entry.iter().filter(|name| !is_table(name));
                others.filter(move |(_, name)| !own.contains(name))
            });
            return Some(unknown.collect());
        }
        let names: Vec<_> = list.iter().flatten().collect();
        let unknown = names
            .iter()
            .filter(|(_, name)| !self.columns.contains(name));
        let unknown: Vec<_> = unknown.copied().collect();
        (unknown.len() * 2 <= names.len()).then_some(unknown)
    }
}

#[tokio::test]
async fn every_list_names_tables_and_columns_of_the_schema() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // With the tables that only join others, which the schema does not list.
    let stored: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public'",
    )
    .fetch_all(&pool)
    .await?;
    let described = pg_tables().iter().flat_map(|table| {
        let columns = table.columns().iter().map(|column| column.name);
        let relations = table.relations().iter();
        let names = columns.chain(relations.map(|relation| relation.property_name));
        names.map(|name| (table.table_name, name))
    });
    let telemetry = ch_tables().iter().flat_map(|table| {
        let columns = table.columns().iter();
        columns.map(|column| (table.table_name, column.key))
    });
    let named = |(table, name): (&str, &str)| (table.to_string(), name.to_string());
    let schema = Schema::of(described.chain(telemetry).map(named).chain(stored));

    let (mut names, mut wrong, mut with_others) = (0, Vec::new(), BTreeSet::new());
    for (place, source) in sources_of("crates/ou-db-pg")? {
        for (name, list) in lists_of(&source) {
            let Some(unknown) = schema.unknown(&list) else {
                continue;
            };
            if WITH_OTHER_WORDS.contains(&name) {
                with_others.extend((!unknown.is_empty()).then(|| name.to_string()));
                continue;
            }
            names += list.iter().map(Vec::len).sum::<usize>();
            let unknown = unknown.into_iter();
            wrong.extend(unknown.map(|(line, word)| format!("{place}:{line}: {word} in {name}")));
        }
    }
    assert!(names > 3_000, "only {names} names were found in the lists");
    assert!(
        wrong.is_empty(),
        "the schema does not have these names, or not in the table they stand with: {wrong:#?}. \
         Correct the name. A list that holds other words too is added to WITH_OTHER_WORDS."
    );
    assert_eq!(
        with_others.iter().map(String::as_str).collect::<Vec<_>>(),
        BTreeSet::from(WITH_OTHER_WORDS)
            .into_iter()
            .collect::<Vec<_>>(),
        "a list of WITH_OTHER_WORDS is gone, or holds names alone"
    );
    Ok(())
}

#[test]
fn a_wrong_name_in_a_list_is_found() {
    let columns = [
        ("Incident", "title"),
        ("Incident", "labels"),
        ("Monitor", "name"),
        ("MonitorLabel", "monitorId"),
    ];
    let schema = Schema::of(columns.map(|(table, name)| (table.to_string(), name.to_string())));
    let source = r##"
pub const OF_TABLES: &[(&str, &[&str])] = &[
    // "Incidents" stands in a comment: [
    ("Incident", &["title", "labels"]),
    ("Incident", &["title", "lables"]),
    ("Monitor", &["name", "title"]),
    ("Monitors", &["name"]),
    ("Monitor", "MonitorLabel", "monitorId"),
];
static OF_COLUMNS: [&str; 3] = ["title", "name", "colour"];
const IN_ONE: &[&str] =
    &["Incident.title", "Incident.name", "an-address", "a sentence of words"];
impl Spec {
    pub const ALL: &'static [Spec] = &[Spec { table: "Monitor", column: "nome" }, spec("Incident", r#"title"#)];
}
const OF_SOMETHING_ELSE: [&str; 3] = ["Text", "Number", "name"];
const NO_LIST: &str = "Incidents";
const fn no_constant() -> [&'static str; 1] {
    ["Incidents"]
}
"##;
    let mut found = Vec::new();
    for (name, list) in lists_of(source) {
        let unknown = schema.unknown(&list).unwrap_or_default();
        found.extend(
            unknown
                .into_iter()
                .map(|(line, word)| (name, *line, word.clone())),
        );
    }
    let expected = [
        ("OF_TABLES", 5, "lables"),
        ("OF_TABLES", 6, "title"),
        ("OF_TABLES", 7, "Monitors"),
        ("OF_TABLES", 7, "name"),
        ("IN_ONE", 12, "name"),
        ("ALL", 14, "nome"),
        ("OF_COLUMNS", 10, "colour"),
    ];
    assert_eq!(
        found,
        expected.map(|(name, line, word)| (name, line, word.to_string()))
    );
}
