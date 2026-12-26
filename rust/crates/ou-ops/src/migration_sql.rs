//! What a schema migration of the server, a `.sql` file, takes away: what an
//! older release may still use (`whySqlBreaks` of
//! `Scripts/Install/RollbackCheck.js`, by the rule of #12888 in
//! `Scripts/Postgres/MigrationContract.js`). A migration must not drop, rename
//! or retype what the release before it still uses. One that drops what no
//! release has used for a while says since when:
//! `-- contract: unused since X.Y.Z`.
//!
//! `Tests/Ops/Fixtures/SqlMigrationsJudged.json` holds both to the same answers.

use std::collections::HashSet;

use crate::update::{parse_version, SemVer};

/// A piece of SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    kind: Kind,
    /// Its text: a name without its quotes.
    text: String,
    /// Whether white space stands before it.
    spaced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A keyword, a number, or a name without quotes.
    Word,
    /// A name in double quotes.
    Quoted,
    /// Any other sign.
    Sign,
}

/// A migration's SQL in pieces, and its comments. SQL written in a string or
/// a `$$` body, which a migration can run too, is read like the rest.
#[derive(Debug, Default)]
struct Scanned {
    tokens: Vec<Token>,
    comments: Vec<String>,
}

/// The text up to the closing `quote`, whose double stands for itself, and
/// what comes after it.
fn quoted(rest: &str, quote: char) -> (String, &str) {
    let mut text = String::new();
    let mut signs = rest.char_indices().peekable();
    while let Some((at, sign)) = signs.next() {
        if sign != quote {
            text.push(sign);
        } else if signs.next_if(|(_, next)| *next == quote).is_some() {
            text.push(quote);
        } else {
            return (text, &rest[at + quote.len_utf8()..]);
        }
    }
    (text, "")
}

/// The text of a `/*` comment, which can hold others, and what comes after it.
fn block_comment(rest: &str) -> (&str, &str) {
    let mut depth = 1;
    let mut at = 0;
    while let Some(found) = rest[at..].find(['/', '*']) {
        at += found;
        if rest[at..].starts_with("/*") {
            depth += 1;
            at += 2;
        } else if rest[at..].starts_with("*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return (&rest[..at - 2], &rest[at..]);
            }
        } else {
            at += 1;
        }
    }
    (rest, "")
}

fn is_word_sign(sign: char) -> bool {
    sign.is_alphanumeric() || matches!(sign, '_' | '$')
}

impl Scanned {
    /// Reads `rest`. A string's text has no comments of its own.
    fn read(&mut self, mut rest: &str, is_string: bool) {
        let mut spaced = true;
        while let Some(sign) = rest.chars().next() {
            let after = &rest[sign.len_utf8()..];
            if sign.is_whitespace() {
                spaced = true;
                rest = after;
            } else if !is_string && rest.starts_with("--") {
                let (comment, next) = after[1..].split_once('\n').unwrap_or((&after[1..], ""));
                self.comments.push(comment.to_string());
                spaced = true;
                rest = next;
            } else if !is_string && rest.starts_with("/*") {
                let (comment, next) = block_comment(&after[1..]);
                self.comments.push(comment.to_string());
                spaced = true;
                rest = next;
            } else if sign == '\'' {
                let (text, next) = quoted(after, '\'');
                self.push(Kind::Sign, "'".to_string(), &mut spaced);
                self.read(&text, true);
                self.push(Kind::Sign, "'".to_string(), &mut spaced);
                rest = next;
            } else if sign == '"' {
                let (text, next) = quoted(after, '"');
                self.push(Kind::Quoted, text, &mut spaced);
                rest = next;
            } else if sign != '$' && is_word_sign(sign) {
                let end = rest.find(|c| !is_word_sign(c)).unwrap_or(rest.len());
                self.push(Kind::Word, rest[..end].to_string(), &mut spaced);
                rest = &rest[end..];
            } else {
                self.push(Kind::Sign, sign.to_string(), &mut spaced);
                rest = after;
            }
        }
    }

    fn push(&mut self, kind: Kind, text: String, spaced: &mut bool) {
        self.tokens.push(Token {
            kind,
            text,
            spaced: std::mem::take(spaced),
        });
    }
}

/// Pieces as SQL writes them, with one space where there was white space.
fn written(tokens: &[Token]) -> String {
    let mut text = String::new();
    for token in tokens {
        if token.spaced && !text.is_empty() {
            text.push(' ');
        }
        if token.kind == Kind::Quoted {
            text.push('"');
            text.push_str(&token.text);
            text.push('"');
        } else {
            text.push_str(&token.text);
        }
    }
    text
}

/// Reads the pieces of a statement one after the other.
#[derive(Debug, Clone, Copy)]
struct Reader<'a>(&'a [Token]);

impl<'a> Reader<'a> {
    fn is_sign(&self, sign: &str) -> bool {
        self.0
            .first()
            .is_some_and(|token| token.kind == Kind::Sign && token.text == sign)
    }

    /// Whether these keywords are next; it goes past them when they are.
    fn takes(&mut self, keywords: &str) -> bool {
        let mut rest = self.0;
        for keyword in keywords.split(' ') {
            match rest.split_first() {
                Some((token, after))
                    if token.kind == Kind::Word && token.text.eq_ignore_ascii_case(keyword) =>
                {
                    rest = after;
                }
                _ => return false,
            }
        }
        self.0 = rest;
        true
    }

    /// Whether one of these is next; it goes past it when it is.
    fn takes_any(&mut self, keywords: &[&str]) -> bool {
        keywords.iter().any(|one| self.takes(one))
    }

    /// Whether one of these is next.
    fn is_any(mut self, keywords: &[&str]) -> bool {
        self.takes_any(keywords)
    }

    /// The name that is next, without quotes or its schema.
    fn name(&mut self) -> Option<String> {
        let mut name = None;
        while let Some((token, after)) = self.0.split_first() {
            if token.kind == Kind::Sign {
                break;
            }
            name = Some(token.text.clone());
            self.0 = after;
            if !self.is_sign(".") {
                break;
            }
            self.0 = &self.0[1..];
        }
        name
    }

    /// What comes after these keywords, wherever they stand first.
    fn after(&self, keywords: &str) -> Option<Reader<'a>> {
        (0..self.0.len()).find_map(|at| {
            let mut reader = Reader(&self.0[at..]);
            reader.takes(keywords).then_some(reader)
        })
    }
}

/// What a statement changes of the schema.
#[derive(Debug, Default)]
struct Change {
    creates: Option<String>,
    drops_tables: Vec<String>,
    /// The table an `ALTER TABLE` changes, and what of it.
    table: String,
    adds: Vec<String>,
    drops: Vec<String>,
    renames: Vec<(String, String)>,
    renamed_to: Option<String>,
    types: Vec<(String, String)>,
}

/// What follows `CREATE TABLE`, however the table is kept.
fn after_create_table<'a>(statement: Reader<'a>) -> Option<Reader<'a>> {
    (0..statement.0.len()).find_map(|at| {
        let mut reader = Reader(&statement.0[at..]);
        if !reader.takes("CREATE") {
            return None;
        }
        reader.takes_any(&["GLOBAL", "LOCAL"]);
        reader.takes_any(&["TEMPORARY", "TEMP", "UNLOGGED"]);
        reader.takes("TABLE").then_some(reader)
    })
}

impl Change {
    fn of(statement: &[Token]) -> Self {
        let statement = Reader(statement);
        let mut change = Self::default();
        if let Some(mut created) = after_create_table(statement) {
            created.takes("IF NOT EXISTS");
            change.creates = created.name();
        }
        if let Some(mut dropped) = statement.after("DROP TABLE") {
            dropped.takes("IF EXISTS");
            while let Some(table) = dropped.name() {
                change.drops_tables.push(table);
                if !dropped.is_sign(",") {
                    break;
                }
                dropped.0 = &dropped.0[1..];
            }
        }
        if let Some(mut altered) = statement.after("ALTER TABLE") {
            altered.takes("IF EXISTS");
            altered.takes("ONLY");
            change.table = altered.name().unwrap_or_default();
            if altered.is_sign("*") {
                altered.0 = &altered.0[1..];
            }
            let mut depth = 0_i32;
            for clause in altered.0.split(|token| {
                if token.kind == Kind::Sign {
                    match token.text.as_str() {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        "," => return depth <= 0,
                        _ => {}
                    }
                }
                false
            }) {
                change.read_clause(Reader(clause));
            }
        }
        change
    }

    /// A clause of an `ALTER TABLE`.
    fn read_clause(&mut self, mut clause: Reader<'_>) {
        if clause.takes("ADD") {
            let is_column = clause.takes("COLUMN");
            clause.takes("IF NOT EXISTS");
            if is_column
                || !clause.is_any(&[
                    "CONSTRAINT",
                    "PRIMARY",
                    "UNIQUE",
                    "CHECK",
                    "FOREIGN",
                    "EXCLUDE",
                    "GENERATED",
                ])
            {
                self.adds.extend(clause.name());
            }
        } else if clause.takes("DROP") {
            let is_column = clause.takes("COLUMN");
            clause.takes("IF EXISTS");
            if is_column
                || !clause.is_any(&["CONSTRAINT", "DEFAULT", "NOT", "IDENTITY", "EXPRESSION"])
            {
                self.drops.extend(clause.name());
            }
        } else if clause.takes("RENAME") {
            if clause.takes("TO") {
                self.renamed_to = clause.name();
            } else if clause.takes("COLUMN") || !clause.is_any(&["CONSTRAINT"]) {
                let from = clause.name();
                if clause.takes("TO") {
                    self.renames.extend(from.zip(clause.name()));
                }
            }
        } else if clause.takes("ALTER") {
            clause.takes("COLUMN");
            let column = clause.name();
            clause.takes("SET DATA");
            if clause.takes("TYPE") {
                let end = (0..clause.0.len())
                    .find(|at| Reader(&clause.0[*at..]).takes("USING"))
                    .unwrap_or(clause.0.len());
                self.types
                    .extend(column.map(|column| (column, written(&clause.0[..end]))));
            }
        }
    }
}

/// `contractChangesOf`: the first thing these statements take away that they
/// did not make themselves, said as `it` does it.
fn takes_away(changes: &[Change]) -> Option<String> {
    let created: HashSet<&str> = changes
        .iter()
        .filter_map(|change| change.creates.as_deref())
        .collect();
    // Columns added before a statement: new, unless they were dropped first.
    let mut added: HashSet<(&str, &str)> = HashSet::new();
    let mut dropped: HashSet<(&str, &str)> = HashSet::new();
    for (index, change) in changes.iter().enumerate() {
        if let Some(table) = change
            .drops_tables
            .iter()
            .find(|table| !created.contains(table.as_str()))
        {
            return Some(format!("drops the table \"{table}\""));
        }
        let table = change.table.as_str();
        if table.is_empty() {
            continue;
        }
        let is_new = |column: &str| created.contains(table) || added.contains(&(table, column));
        for column in &change.drops {
            if !is_new(column) {
                let comes_back = changes[index + 1..]
                    .iter()
                    .any(|later| later.table == table && later.adds.contains(column));
                return Some(format!(
                    "drops the column \"{column}\" of \"{table}\"{}",
                    if comes_back {
                        " and adds it back, which empties it"
                    } else {
                        ""
                    }
                ));
            }
            dropped.insert((table, column.as_str()));
        }
        if let Some((column, to)) = change.renames.iter().find(|(column, _)| !is_new(column)) {
            return Some(format!(
                "renames the column \"{column}\" of \"{table}\" to \"{to}\""
            ));
        }
        if let Some(to) = change
            .renamed_to
            .as_ref()
            .filter(|_| !created.contains(table))
        {
            return Some(format!("renames the table \"{table}\" to \"{to}\""));
        }
        if let Some((column, to)) = change.types.iter().find(|(column, _)| !is_new(column)) {
            return Some(format!(
                "changes the type of the column \"{column}\" of \"{table}\" to {to}"
            ));
        }
        for column in &change.adds {
            if !dropped.contains(&(table, column.as_str())) {
                added.insert((table, column.as_str()));
            }
        }
    }
    None
}

/// The release a comment's `contract: unused since X.Y.Z` names.
fn marker_of(comment: &str) -> Option<SemVer> {
    let lower = comment.to_ascii_lowercase();
    let (_, after) = lower.split_once("contract:")?;
    let version = after
        .trim_start()
        .strip_prefix("unused since")
        .filter(|rest| rest.starts_with(char::is_whitespace))?
        .split_whitespace()
        .next()?
        .trim_end_matches(|c: char| !c.is_ascii_digit());
    (version.split('.').count() == 3)
        .then(|| parse_version(version))
        .flatten()
}

/// Why OneUptime `version` cannot run on the schema the migration `source`
/// leaves; `None` when it can.
pub fn why_it_breaks(source: &str, version: &str) -> Option<String> {
    let mut scanned = Scanned::default();
    scanned.read(source, false);
    let marker = scanned
        .comments
        .iter()
        .filter_map(|comment| marker_of(comment))
        .max();
    if let Some(marker) = marker {
        let is_older = parse_version(version).is_none_or(|version| version < marker);
        return is_older.then(|| {
            format!("it drops what OneUptime has not used since {marker}, and {version} is older")
        });
    }
    let changes: Vec<Change> = scanned
        .tokens
        .split(|token| token.kind == Kind::Sign && token.text == ";")
        .map(Change::of)
        .collect();
    takes_away(&changes).map(|says| format!("it {says}"))
}
