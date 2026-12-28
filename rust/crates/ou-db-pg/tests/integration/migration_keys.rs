//! What an upgrade reads out of stored JSON is something that OneUptime has written there.
//!
//! A step that asks for a key that nothing writes takes every record for one without it. Its own
//! tests cannot tell: their rows have the key.

use super::sources::{line_of, literals, sources};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

/// Where the steps of an upgrade are, beside the SQL migrations.
const STEPS: [&str; 4] = [
    "crates/ou-setup/src/migrations_",
    "crates/ou-setup/src/data_migrations",
    "crates/ou-app/src/data_migration_domain",
    "crates/ou-db-pg/src/bridge_",
];

/// What a step reads and nothing else in this server names, and who writes it.
const WRITTEN_BY_OTHERS: [(&str, &str); 6] = [
    ("default_kind", "ClickHouse, in its list of columns"),
    ("indnullsnotdistinct", "PostgreSQL, in its list of indexes"),
    ("correlatedAt", "the older server, in an insight"),
    (
        "suppressDuplicateFixDispatch",
        "the older server, in an insight",
    ),
    (
        "raisePriorityTo",
        "the older server, in a playbook step before 18.0.0",
    ),
    (
        "huntressReportId",
        "the step itself, which asks whether it was there",
    ),
];

/// The calls that read a key of a JSON value.
const CALLS: [&str; 6] = [
    ".get(",
    ".get_mut(",
    ".remove(",
    ".contains_key(",
    ".pointer(",
    ".pointer_mut(",
];

/// A key that a step reads.
struct Key {
    at: usize,
    name: String,
    /// Rust reads it, of a value or of a row that a statement answered.
    is_read_by_rust: bool,
}

fn is_word(letter: char) -> bool {
    letter.is_alphanumeric() || matches!(letter, '_' | '-')
}

/// The text in single quotes that `sql` begins with.
fn quoted(sql: &str) -> Option<&str> {
    sql.trim_start().strip_prefix('\'')?.split('\'').next()
}

/// The names after each `.` of a JSON path such as `$.nodes[*].data ? (@.type == "Log")`.
fn names_of_path(path: &str) -> impl Iterator<Item = &str> {
    path.split('.').skip(1).filter_map(|part| {
        let part = part.trim_start_matches('"');
        let end = part.find(|letter| !is_word(letter)).unwrap_or(part.len());
        (end > 0).then_some(&part[..end])
    })
}

/// The JSON keys that `sql` reads.
fn keys_of_sql(sql: &str) -> impl Iterator<Item = &str> {
    let mut keys = Vec::new();
    for (at, _) in sql.match_indices("->") {
        keys.extend(quoted(sql[at + 2..].trim_start_matches('>')));
    }
    for (at, _) in sql.match_indices("#>") {
        let path = quoted(sql[at + 2..].trim_start_matches('>'));
        let path = path.and_then(|path| path.strip_prefix('{')?.strip_suffix('}'));
        let names = path.into_iter().flat_map(|path| path.split(','));
        keys.extend(names.map(str::trim));
    }
    for (at, _) in sql.match_indices('?') {
        // After `@?` stands a JSON path.
        if sql[..at].ends_with('@') {
            continue;
        }
        let after = &sql[at + 1..];
        let list = after.trim_start_matches(['|', '&']).trim_start();
        if let Some(list) = list.strip_prefix("ARRAY[") {
            let list = list.split(']').next().unwrap_or_default();
            keys.extend(list.split('\'').skip(1).step_by(2));
        } else {
            keys.extend(quoted(after));
        }
    }
    for (at, _) in sql.match_indices("@>") {
        let holds = quoted(&sql[at + 2..]).unwrap_or_default();
        let parts: Vec<&str> = holds.split('"').collect();
        let texts = parts.windows(2).skip(1).step_by(2);
        let names = texts.filter(|text| text[1].trim_start().starts_with(':'));
        keys.extend(names.map(|name| name[0]));
    }
    for start in ["'$.", "'strict $.", "'lax $."] {
        for (at, _) in sql.match_indices(start) {
            let path = &sql[at + start.len() - 1..];
            keys.extend(names_of_path(path.split('\'').next().unwrap_or_default()));
        }
    }
    // A question mark in quotes is no operator, and what follows it is SQL.
    keys.into_iter().filter(|key| !key.contains(['(', ',']))
}

/// The keys that the Rust of a step reads, and those that the SQL in it reads.
fn keys_of_step(source: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    for (at, text) in literals(source) {
        let (before, after) = (&source[..at.start], &source[at.end..]);
        let is_index = after.starts_with(']')
            && before.strip_suffix('[').is_some_and(|value| {
                value.ends_with(|end| is_word(end) || matches!(end, ')' | ']'))
            });
        let is_read_by_rust =
            is_index || CALLS.iter().any(|call| before.trim_end().ends_with(call));
        let names: Vec<&str> = match (is_read_by_rust, is_index) {
            (_, true) => vec![&text],
            (true, _) => text.split('/').collect(),
            _ => keys_of_sql(&text).collect(),
        };
        keys.extend(names.into_iter().map(|name| Key {
            at: at.start,
            name: name.to_string(),
            is_read_by_rust,
        }));
    }
    keys
}

/// Whether `source` has `word` by itself on a line that is no comment.
fn says(source: &str, word: &str) -> bool {
    let is_by_itself = |(at, _): (usize, &str)| {
        let (before, after) = (&source[..at], &source[at + word.len()..]);
        let line = before.rsplit('\n').next().unwrap_or_default();
        !line.trim_start().starts_with("//")
            && !before.ends_with(is_word)
            && !after.starts_with(is_word)
    };
    // Most sources do not have it, and this is the quick way to know.
    source.contains(word) && source.match_indices(word).any(is_by_itself)
}

/// What a field of a Rust record is called that is stored as `userId`: `user_id`.
fn as_field(key: &str) -> String {
    let mut field = String::new();
    for letter in key.chars() {
        if letter.is_uppercase() {
            field.push('_');
        }
        field.extend(letter.to_lowercase());
    }
    field
}

/// The keys that `steps` read and none of `others` names, with where they are read.
fn unknown_keys(steps: &[(String, String)], others: &[&str]) -> BTreeSet<(String, String)> {
    let mut unknown = BTreeSet::new();
    let mut named = BTreeMap::new();
    for (place, source) in steps {
        let keys = if place.ends_with(".sql") {
            let names = keys_of_sql(source).map(str::to_string);
            let key = |name| Key {
                at: 0,
                name,
                is_read_by_rust: false,
            };
            names.map(key).collect()
        } else {
            keys_of_step(source)
        };
        for Key {
            at,
            name,
            is_read_by_rust,
        } in keys
        {
            let is_place_in_list = name.chars().all(|letter| letter.is_ascii_digit());
            // A column of a row that the step's own statement answered.
            let is_column = is_read_by_rust
                && [format!(" AS {name}"), format!(" AS \"{name}\"")]
                    .iter()
                    .any(|column| source.contains(column));
            let is_named = *named.entry(name.clone()).or_insert_with(|| {
                [name.clone(), as_field(&name)]
                    .iter()
                    .any(|word| others.iter().any(|other| says(other, word)))
            });
            if !is_place_in_list && !is_column && !is_named {
                unknown.insert((name, format!("{place}:{}", line_of(source, at))));
            }
        }
    }
    unknown
}

#[test]
fn an_upgrade_asks_stored_json_only_for_what_is_written_there() -> Result<(), Box<dyn Error>> {
    let is_step = |place: &str| STEPS.iter().any(|step| place.starts_with(step));
    let (mut steps, others): (Vec<_>, Vec<_>) = sources()?
        .into_iter()
        .partition(|(place, _)| is_step(place));
    for step in STEPS {
        let is_there = steps.iter().any(|(place, _)| place.starts_with(step));
        assert!(is_there, "no upgrade step is in {step} any more");
    }
    let migrations = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for entry in std::fs::read_dir(migrations)? {
        let path = entry?.path();
        if path.extension().is_some_and(|kind| kind == "sql") {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            steps.push((name.into_owned(), std::fs::read_to_string(&path)?));
        }
    }
    let others: Vec<&str> = others.iter().map(|(_, source)| source.as_str()).collect();
    let unknown = unknown_keys(&steps, &others);
    let is_listed = |key: &str| WRITTEN_BY_OTHERS.iter().any(|(listed, _)| *listed == key);
    let made_up: Vec<_> = unknown.iter().filter(|(key, _)| !is_listed(key)).collect();
    assert!(
        made_up.is_empty(),
        "nothing writes what these steps read: {made_up:#?}"
    );
    let is_read = |listed: &str| unknown.iter().any(|(key, _)| key == listed);
    let gone: Vec<_> = WRITTEN_BY_OTHERS
        .iter()
        .filter(|(key, _)| !is_read(key))
        .collect();
    assert!(
        gone.is_empty(),
        "no step reads these now, or this server writes them: {gone:?}"
    );
    Ok(())
}

#[test]
fn a_key_that_nothing_writes_is_found_however_it_is_read() {
    let step = |source: &str| vec![("step.rs".to_string(), source.to_string())];
    let written =
        ["struct Link { user_id: String }\n// madeUp\njson!({ \"name\": 1, \"type\": 2 })"];
    for read in [
        r#""SELECT \"data\" ->> 'madeUp' AS \"madeUp\" FROM \"Link\"""#,
        r#""SELECT \"data\" #>> '{name,0,madeUp}' FROM \"Link\"""#,
        r#""SELECT 1 FROM \"Link\" WHERE \"data\" ? 'madeUp'""#,
        r#""SELECT 1 FROM \"Link\" WHERE \"data\" ?| ARRAY['name', 'madeUp']""#,
        r##"r#"SELECT 1 FROM "Link" WHERE "data" @> '{"name": {"madeUp": 1}}'"#"##,
        r#""jsonb_path_exists(data, '$.name[*].madeUp ? (@.type == 1)')""#,
        r#"value.get("madeUp")"#,
        r#"value.pointer("/name/0/madeUp")"#,
        r#"value["madeUp"]"#,
    ] {
        assert_eq!(unknown_keys(&step(read), &written).len(), 1, "{read}");
        let known = read.replace("madeUp", "userId");
        assert!(unknown_keys(&step(&known), &written).is_empty(), "{known}");
    }
    let column = r#""SELECT count() AS madeUp FROM x"; row.get("madeUp")"#;
    assert!(unknown_keys(&step(column), &written).is_empty());
}
