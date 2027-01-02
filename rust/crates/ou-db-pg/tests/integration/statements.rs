//! The statements in the sources name tables and columns that the database has (#18342). A wrong
//! name would else be met by the one who opens the page that runs the statement.
//!
//! PostgreSQL prepares each statement that stands whole in the sources. Of one that is filled in
//! or put together as it runs, each name in double quotes is looked up. And an `INSERT` lists
//! every column that must have a value.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgDatabaseError, PgErrorPosition};
use sqlx::{AssertSqlSafe, Executor, PgPool, Postgres, SqlSafeStr};

use super::sources::{compare, line_of, literals, sources};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What a statement names although the database of this release does not have it: the file, the
/// name, and why that is right.
const LISTED: [(&str, &str, &str); 14] = [
    (
        "crates/ou-app/src/data_migration_domain/pre17_security_runbooks/huntress.rs",
        "HuntressConnection",
        OF_AN_OLDER_RELEASE,
    ),
    (
        "crates/ou-app/src/data_migration_domain/pre17_security_runbooks/huntress.rs",
        "HuntressConnectionLabel",
        OF_AN_OLDER_RELEASE,
    ),
    (
        "crates/ou-app/src/data_migration_domain/pre17_security_runbooks/huntress.rs",
        "HuntressConnectionOnCallDutyPolicy",
        OF_AN_OLDER_RELEASE,
    ),
    (
        "crates/ou-app/src/data_migration_domain/pre17_security_runbooks/huntress.rs",
        "HuntressIncidentReport",
        OF_AN_OLDER_RELEASE,
    ),
    (
        "crates/ou-auth/src/pg_store/consents_from_before.rs",
        "oidc",
        OF_A_PART_FILLED_IN,
    ),
    (
        "crates/ou-auth/src/pg_store/consents_from_before.rs",
        "saml",
        OF_A_PART_FILLED_IN,
    ),
    (
        "crates/ou-auth/src/pg_store/sso_consent.rs",
        "oidc",
        OF_A_PART_FILLED_IN,
    ),
    (
        "crates/ou-auth/src/pg_store/sso_consent.rs",
        "saml",
        OF_A_PART_FILLED_IN,
    ),
    (
        "crates/ou-db-pg/src/bridge_custom.rs",
        "deletedByUserId",
        OF_AN_OLDER_RELEASE,
    ),
    (
        "crates/ou-db-pg/src/bridge_custom.rs",
        "serviceId",
        OF_AN_OLDER_RELEASE,
    ),
    (
        "crates/ou-db-pg/src/bridge_custom/forms_and_cases.rs",
        "IncidentForm",
        OF_AN_OLDER_RELEASE,
    ),
    (
        "crates/ou-domain-incidents/src/grouping/resources.rs",
        "r",
        OF_THE_STATEMENT_AROUND_IT,
    ),
    (
        "crates/ou-domain-incidents/src/live_notifications/page_facts.rs",
        "record",
        OF_THE_STATEMENT_AROUND_IT,
    ),
    (
        "crates/ou-setup/src/migrations_pre17/postgres_platform.rs",
        "HuntressConnection",
        OF_AN_OLDER_RELEASE,
    ),
];

const OF_AN_OLDER_RELEASE: &str = "moves what an older release stored";
const OF_THE_STATEMENT_AROUND_IT: &str = "names a table of the statement it is filled in to";
const OF_A_PART_FILLED_IN: &str = "names a column of a part that is filled in to it";

/// The words that a table's name follows.
const BEFORE_A_TABLE: [&str; 5] = ["FROM", "INTO", "JOIN", "UPDATE", "USING"];

/// The words that a column's name follows, in SQL and hardly in anything else.
const BEFORE_A_COLUMN: [&str; 8] = [
    "AND",
    "BY",
    "ON",
    "OR",
    "RETURNING",
    "SELECT",
    "SET",
    "WHERE",
];

/// A part of a statement. What it says in single quotes and in comments is left out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Token<'a> {
    /// `"name"`
    Name(&'a str),
    /// The dot of `x."name"`
    Of,
    Word(&'a str),
    Sign(char),
}

/// Whether `word` has a part that is filled in as the statement runs: `{table}`, `__TABLE__`.
fn is_filled_in(word: &str) -> bool {
    word.contains('{') || word.starts_with("__")
}

/// The tokens of `text`, with two of nothing before them and two behind.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let is_in_name = |c: char| c.is_alphanumeric() || c == '_';
    let is_in_word = |c: char| is_in_name(c) || "${}".contains(c);
    let nothing = [Token::Sign(' '); 2];
    let mut tokens = nothing.to_vec();
    let mut at = 0;
    while let Some(first) = text[at..].chars().next() {
        let rest = &text[at..];
        let next = &rest[first.len_utf8()..];
        at += match first {
            '\'' => next.find('\'').map_or(rest.len(), |end| end + 2),
            '-' if next.starts_with('-') => rest.find('\n').unwrap_or(rest.len()),
            '"' => match next.split_once('"') {
                Some((name, _))
                    if !name.is_empty() && !is_filled_in(name) && name.chars().all(is_in_name) =>
                {
                    tokens.push(Token::Name(name));
                    name.len() + 2
                }
                _ => {
                    tokens.push(Token::Sign(first));
                    1
                }
            },
            '.' if next.starts_with('"') && !text[..at].ends_with(char::is_whitespace) => {
                // `public."Incident"` is the table.
                if tokens.last() == Some(&Token::Word("public")) {
                    tokens.pop();
                } else {
                    tokens.push(Token::Of);
                }
                1
            }
            _ if is_in_word(first) => {
                let end = rest.find(|c| !is_in_word(c)).unwrap_or(rest.len());
                tokens.push(Token::Word(&rest[..end]));
                end
            }
            _ => {
                if !first.is_whitespace() {
                    tokens.push(Token::Sign(first));
                }
                first.len_utf8()
            }
        };
    }
    tokens.extend(nothing);
    tokens
}

/// The names in the list that `tokens` begin with, and whether that is all of it: a part may be
/// filled in, or follow as it runs.
fn list<'a>(tokens: &[Token<'a>]) -> (Vec<&'a str>, bool) {
    let (mut names, mut is_all) = (Vec::new(), true);
    for token in tokens {
        match token {
            Token::Name(name) => names.push(*name),
            Token::Word(name) if !is_filled_in(name) => names.push(name),
            Token::Sign(',') => {}
            Token::Sign(')') => return (names, is_all),
            _ => is_all = false,
        }
    }
    (names, false)
}

/// What a text names of the database, and what it calls that.
#[derive(Default)]
struct Names<'a> {
    /// The tables it reads and writes
    tables: BTreeSet<&'a str>,
    /// The columns, each with what stands before its dot
    columns: BTreeSet<(&'a str, &'a str)>,
    /// The names it gives itself: behind `AS`, in its `WITH`, and to its tables
    given: BTreeSet<&'a str>,
    /// The tables that a name before a dot stands for
    stands_for: BTreeMap<&'a str, BTreeSet<&'a str>>,
    /// The tables that an `INSERT` writes to, each with the columns that it lists
    inserts: Vec<(&'a str, Vec<&'a str>)>,
    /// Whether it begins as a statement does
    is_statement: bool,
    /// Whether a part of it is filled in
    is_filled_in: bool,
    /// Whether it may read a table that it does not name: one that is filled in, or that of
    /// another statement in the same text
    reads_more: bool,
    /// Whether it reads a table of PostgreSQL itself, whose columns the schema does not have
    reads_catalog: bool,
}

/// What `text` names, if it is SQL that names something in double quotes.
fn names_in(text: &str) -> Option<Names<'_>> {
    use Token::{Name, Of, Sign, Word};

    let tokens = tokens(text);
    let mut names = Names::default();
    let mut is_sql = false;
    match tokens[2] {
        // They name an index or a constraint, or a column before there is one.
        Word("ALTER" | "CREATE" | "DROP") => return None,
        Word("DELETE" | "INSERT" | "SELECT" | "UPDATE" | "WITH") => names.is_statement = true,
        _ => {}
    }
    for (at, near) in tokens.windows(5).enumerate() {
        let &[earlier, before, token, next, later] = near else {
            continue;
        };
        let is_part_filled_in = matches!(token, Word(word) if is_filled_in(word));
        names.is_filled_in |= is_part_filled_in;
        let is_table = matches!(before, Word(word) if BEFORE_A_TABLE.contains(&word))
            // `IS DISTINCT FROM "name"`, `EXTRACT(EPOCH FROM "createdAt")`
            && !matches!(earlier, Word("DISTINCT" | "EPOCH"));
        names.reads_catalog |= is_table
            && matches!(token, Word(table) if table.starts_with("pg_") || table == "information_schema");
        match (before, token, next) {
            // `AS "name"`, `AS name("column", "column")`
            (Word("AS"), Name(name) | Word(name), _) => {
                names.given.insert(name);
                if next == Sign('(') {
                    names.given.extend(list(&tokens[at + 4..]).0);
                }
            }
            // `WITH name AS (`
            (_, Name(name) | Word(name), Word("AS"))
                if matches!(later, Sign('(') | Word("MATERIALIZED" | "NOT")) =>
            {
                is_sql |= matches!(token, Name(_));
                names.given.insert(name);
            }
            (Word("COLLATE"), Name(_), _) => {}
            (_, Name(table), _) if is_table => {
                is_sql = true;
                names.tables.insert(table);
                names.stands_for.entry(table).or_default().insert(table);
                if before == Word("INTO") {
                    names
                        .stands_for
                        .entry("EXCLUDED")
                        .or_default()
                        .insert(table);
                    if let (Sign('('), (columns, true)) = (next, list(&tokens[at + 4..])) {
                        names.inserts.push((table, columns));
                    }
                }
                let alias = if next == Word("AS") { later } else { next };
                if let Name(alias) | Word(alias) = alias {
                    if alias.contains(char::is_lowercase) {
                        names.given.insert(alias);
                        names.stands_for.entry(alias).or_default().insert(table);
                    }
                }
            }
            // What stands before a column's dot.
            (_, Name(_), Of) => {}
            (_, Sign('"'), _) if is_table => names.reads_more = true,
            (_, Word(_), _) if is_table && is_part_filled_in => names.reads_more = true,
            // A `WITH` of its own, or a table of another system: ours are named in quotes.
            (_, Word(table), Word(alias)) if is_table && alias.contains(char::is_lowercase) => {
                names.stands_for.entry(alias).or_default().insert(table);
            }
            (_, Sign(';'), next) if next != Sign(' ') => names.reads_more = true,
            (Of, Name(column), _) => {
                is_sql = true;
                let of = match earlier {
                    Name(of) | Word(of) => of,
                    _ => "",
                };
                names.columns.insert((of, column));
            }
            (_, Name(column), _) => {
                is_sql |= matches!(before, Word(word) if BEFORE_A_COLUMN.contains(&word));
                names.columns.insert(("", column));
            }
            _ => {}
        }
    }
    is_sql.then_some(names)
}

/// The tables and columns of a database.
#[derive(Default)]
struct Schema {
    /// The columns of each table, and whether an `INSERT` has to give it a value
    tables: BTreeMap<String, BTreeMap<String, bool>>,
    /// The columns of all tables
    columns: BTreeSet<String>,
}

impl Schema {
    fn of(columns: Vec<(String, String, bool)>) -> Self {
        let mut schema = Self::default();
        for (table, column, is_required) in columns {
            schema.columns.insert(column.clone());
            let columns = schema.tables.entry(table).or_default();
            columns.insert(column, is_required);
        }
        schema
    }

    /// What `names` has and the database not, each name with what is wrong. `given` are the
    /// names that the texts of the same file give themselves.
    fn lacks(&self, names: &Names, given: &BTreeSet<&str>) -> Vec<(String, String)> {
        let mut lacking = Vec::new();
        for table in &names.tables {
            if !self.tables.contains_key(*table) && !given.contains(table) {
                lacking.push((table.to_string(), format!("there is no table \"{table}\"")));
            }
        }
        let is_table = |name: &&&str| self.tables.contains_key(**name);
        for (of, column) in &names.columns {
            let is_alone = of.is_empty();
            let stands_for = names.stands_for.get(of);
            let is_of_another = stands_for.is_some_and(|tables| {
                let is_known = |name| is_table(&name) || given.contains(name);
                !tables.iter().all(is_known)
            });
            if given.contains(column)
                || is_of_another
                || is_alone && (names.reads_catalog || self.tables.contains_key(*column))
            {
                continue;
            }
            let named = match stands_for {
                Some(tables) => tables.iter().filter(is_table).copied().collect(),
                None if self.tables.contains_key(*of) => vec![*of],
                // Without a dot it is a column of one of the tables that the statement names.
                None if is_alone && names.is_statement && !names.reads_more => {
                    names.tables.iter().filter(is_table).copied().collect()
                }
                None => Vec::new(),
            };
            let why = if named.is_empty() {
                (!self.columns.contains(*column))
                    .then(|| format!("no table has a column \"{column}\""))
            } else {
                let has = |table: &&str| self.tables[*table].contains_key(*column);
                (!named.iter().any(has))
                    .then(|| format!("there is no column \"{column}\" in {}", named.join(", ")))
            };
            lacking.extend(why.map(|why| (column.to_string(), why)));
        }
        lacking
    }

    /// The columns that must have a value and that an `INSERT` of `names` leaves out.
    fn left_out(&self, names: &Names) -> Vec<(String, String)> {
        let mut left_out = Vec::new();
        for (table, listed) in &names.inserts {
            for (column, is_required) in self.tables.get(*table).into_iter().flatten() {
                if *is_required && !listed.contains(&column.as_str()) {
                    let why = format!("the INSERT leaves out \"{column}\", which has no default");
                    left_out.push((column.clone(), why));
                }
            }
        }
        left_out
    }
}

/// What is wrong in a source.
#[derive(Debug)]
struct Wrong {
    line: usize,
    /// The name it is about, or what PostgreSQL says when it names none
    name: String,
    why: String,
}

/// The database of this release, and how much it was asked.
struct Database {
    connection: PoolConnection<Postgres>,
    schema: Schema,
    prepared: usize,
    looked_up: usize,
}

impl Database {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let columns = sqlx::query_as(
            r#"SELECT table_name::text, column_name::text,
                      is_nullable = 'NO' AND column_default IS NULL AND is_identity = 'NO'
                      AND is_generated = 'NEVER'
               FROM information_schema.columns WHERE table_schema = 'public'"#,
        )
        .fetch_all(pool)
        .await?;
        Ok(Self {
            connection: pool.acquire().await?,
            schema: Schema::of(columns),
            prepared: 0,
            looked_up: 0,
        })
    }

    /// Why PostgreSQL refuses `statement`, and at which of its characters.
    async fn refusal(&mut self, statement: &str) -> TestResult<Option<(String, usize)>> {
        self.prepared += 1;
        let statement = AssertSqlSafe(statement.to_string()).into_sql_str();
        let Err(error) = self.connection.prepare(statement).await else {
            return Ok(None);
        };
        let Some(refusal) = error.as_database_error() else {
            return Err(error.into());
        };
        let refusal = refusal.downcast_ref::<PgDatabaseError>();
        let at = match refusal.position() {
            Some(PgErrorPosition::Original(at)) => at,
            _ => 1,
        };
        Ok(Some((refusal.message().to_string(), at)))
    }

    /// What is wrong in the statements of `source`.
    async fn wrong_in(&mut self, source: &str) -> TestResult<Vec<Wrong>> {
        let literals = literals(source);
        let texts: Vec<_> = literals
            .iter()
            .filter(|(_, text)| text.contains('"'))
            .filter_map(|(at, text)| Some((at.start, text.as_ref(), names_in(text)?)))
            .collect();
        let given = texts.iter().flat_map(|(.., names)| names.given.iter());
        let given: BTreeSet<&str> = given.copied().collect();
        let mut wrong = Vec::new();
        for (at, text, names) in &texts {
            let line_at = |end: usize| line_of(source, *at) + text[..end].matches('\n').count();
            let before = source[..*at].trim_end_matches(['r', '#']).trim_end();
            let is_filled_in = names.is_filled_in || before.ends_with("format!(");
            let is_whole = names.is_statement && !names.tables.is_empty() && !is_filled_in;
            let refusal = if is_whole {
                self.refusal(text).await?
            } else {
                None
            };
            // The first half of a statement that goes on as it runs.
            let is_half = refusal.as_ref().is_some_and(|(why, _)| {
                why.ends_with("at end of input") || why.starts_with("unterminated")
            });
            if !is_whole || is_half {
                self.looked_up += names.tables.len() + names.columns.len();
                for (name, why) in self.schema.lacks(names, &given) {
                    let line = line_at(text.find(&format!("\"{name}\"")).unwrap_or_default());
                    wrong.push(Wrong { line, name, why });
                }
            } else if let Some((why, at)) = refusal {
                let end = text.char_indices().nth(at - 1).map_or(0, |(end, _)| end);
                let name = why.split('"').nth(1).unwrap_or(&why).to_string();
                let line = line_at(end);
                wrong.push(Wrong { line, name, why });
            }
            for (name, why) in self.schema.left_out(names) {
                let line = line_at(0);
                wrong.push(Wrong { line, name, why });
            }
        }
        Ok(wrong)
    }
}

#[tokio::test]
async fn every_statement_names_what_the_database_has() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut database = Database::new(&pool).await?;
    let mut found = Vec::new();
    for (place, source) in sources()? {
        for Wrong { line, name, why } in database.wrong_in(&source).await? {
            found.push((place.clone(), name, format!("line {line}: {why}")));
        }
    }
    let Database {
        prepared,
        looked_up,
        ..
    } = database;
    assert!(
        prepared > 5_000 && looked_up > 10_000,
        "only {prepared} statements and {looked_up} names were found in the sources"
    );
    let (unlisted, for_nothing) = compare(&found, &LISTED);
    assert!(
        unlisted.is_empty(),
        "PostgreSQL would refuse these statements: {unlisted:#?}. Correct the name. Where \
         PostgreSQL cannot tell the type of a parameter, write it: $2::timestamptz. A name that \
         is right all the same is listed above with why."
    );
    assert!(
        for_nothing.is_empty(),
        "listed for nothing: {for_nothing:#?}"
    );
    Ok(())
}

/// PostgreSQL is asked about what stands whole, the rest is looked up, and each finding has the
/// line it is on.
#[tokio::test]
async fn a_wrong_name_is_found_with_its_line() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut database = Database::new(&pool).await?;
    let source = r##"
const RIGHT: &str = r#"SELECT label."name" FROM "Label" label WHERE label."_id" = $1"#;
const WRONG_COLUMN: &str = r#"SELECT label."name"
    FROM "Label" label
    WHERE label."identifier" = $1"#;
const WRONG_TABLE: &str = "DELETE FROM \"Lable\" WHERE \"_id\" = $1";
const OF_ANOTHER_TABLE: &str = r#"UPDATE "Label" SET "currentIncidentStateId" = $2"#;
const WITHOUT_ITS_PROJECT: &str = r#"INSERT INTO "Label" ("version", "name", "slug", "color")
    VALUES (1, $1, $2, $3)"#;
const OF_NO_TYPE: &str = r#"SELECT "_id" FROM "Label" WHERE $1 IS NULL OR "name" = $1"#;
fn put_together(sql: &mut String, table: &str) {
    sql.push_str(r#"SELECT "_id" FROM "Label" WHERE "projectId" = "#);
    sql.push_str(r#"SELECT "_id" FROM "Label" WHERE "project" = "#);
    sql.push_str(r#" AND "lables" IS NULL"#);
    sql.push_str(&format!(r#"UPDATE "Label" SET
        "colour" = '{table}'"#));
}
"##;
    let found = database.wrong_in(source).await?;
    let found: Vec<(usize, &str)> = (found.iter())
        .map(|wrong| (wrong.line, wrong.name.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (5, "column label.identifier does not exist"),
            (6, "Lable"),
            (7, "currentIncidentStateId"),
            (8, "projectId"),
            (10, "could not determine data type of parameter $1"),
            (13, "project"),
            (14, "lables"),
            (16, "colour"),
        ]
    );
    Ok(())
}

#[test]
fn the_names_of_a_piece_are_looked_up() {
    let column = |table: &str, column: &str, is_required| {
        (table.to_string(), column.to_string(), is_required)
    };
    let schema = Schema::of(vec![
        column("Incident", "_id", false),
        column("Incident", "title", true),
        column("Incident", "state", true),
        column("Monitor", "_id", false),
        column("Monitor", "name", true),
    ]);
    let wrong_in = |text: &str| -> Option<Vec<String>> {
        let names = names_in(text)?;
        let mut wrong = schema.lacks(&names, &names.given);
        wrong.extend(schema.left_out(&names));
        Some(wrong.into_iter().map(|(_, why)| why).collect())
    };
    let right = [
        r#"SELECT "title" FROM "Incident" WHERE {filter}"#,
        r#" JOIN public."Monitor" AS m ON m."name" = "Incident"."title""#,
        // A name of its own.
        r#"SELECT "title" AS "heading" FROM "Incident" {joins} ORDER BY "heading""#,
        r#"WITH "open" AS (SELECT "_id" FROM {source}) SELECT "open"."_id" FROM "open""#,
        r#" FROM jsonb_to_recordset($1) AS given("id" uuid, "steps" text[], {more}) WHERE "steps" <> """#,
        r#"SELECT to_jsonb("Incident") FROM "Incident" WHERE {filter}"#,
        // It may be a column of the table that is filled in, or of the other statement.
        r#"SELECT "name" FROM "Incident" JOIN "{table}" ON {filter}"#,
        r#"SELECT "name" FROM "Incident" JOIN __TABLE__ ON {filter}"#,
        r#"DELETE FROM "Incident" WHERE {filter}; SELECT "name" FROM {table}"#,
        // No column, and a column where a table would stand.
        r#" ORDER BY "title" COLLATE "C""#,
        r#" AND "title" = '"heading"' -- "heading""#,
        r#" AND "title" IS DISTINCT FROM "state""#,
        r#" AND "title" > EXTRACT(EPOCH FROM "state")"#,
        // Tables of PostgreSQL itself.
        r#"SELECT 1 FROM pg_stat_activity WHERE "datname" = current_database()"#,
        r#"SELECT "table_name" FROM information_schema.columns WHERE {filter}"#,
        // A table of another system.
        r#"SELECT i."schema" FROM {tables} JOIN svv_table_info i ON i."table" = t.name"#,
        // Both columns that must have a value, and a list that goes on as it runs.
        r#"INSERT INTO "Incident" (_id, title, "state") VALUES {rows}"#,
        r#"INSERT INTO "Incident" ("title"{columns}) VALUES {rows}"#,
        r#"INSERT INTO "Incident" ("title", "#,
        r#"INSERT INTO "Incident" SELECT * FROM {rows}"#,
    ];
    for text in right {
        assert_eq!(wrong_in(text), Some(Vec::new()), "{text}");
    }
    let wrong = [
        (
            r#"UPDATE "Incidents" SET "title" = {title}"#,
            "there is no table \"Incidents\"",
        ),
        (
            r#" USING "Monitors" m WHERE m."nome" = "#,
            "there is no table \"Monitors\"",
        ),
        (r#" AND "heading" = "#, "no table has a column \"heading\""),
        (
            r#" AND incident."heading" = "#,
            "no table has a column \"heading\"",
        ),
        (
            r#"SELECT "name" FROM "Incident" WHERE {filter}"#,
            "there is no column \"name\" in Incident",
        ),
        (
            r#" JOIN "Monitor" m ON m."title" = "#,
            "there is no column \"title\" in Monitor",
        ),
        (
            r#" AND "Monitor"."title" = "#,
            "there is no column \"title\" in Monitor",
        ),
        (
            r#"INSERT INTO "Incident" ("title", "state") {rows} ON CONFLICT DO UPDATE SET "title" = EXCLUDED."name""#,
            "there is no column \"name\" in Incident",
        ),
        (
            r#"INSERT INTO "Incident" ("title") {rows}"#,
            "the INSERT leaves out \"state\", which has no default",
        ),
    ];
    for (text, why) in wrong {
        assert_eq!(wrong_in(text), Some(vec![why.to_string()]), "{text}");
    }
    let no_sql = [
        r#"Choose "Save" and then "Close"."#,
        r#"{"heading": "a.b", "from": ["Monitors"]}"#,
        r#"CREATE INDEX "IDX_title" ON "Incident" ("title")"#,
        r#"ALTER TABLE "Incident" ADD COLUMN "heading" text"#,
    ];
    for text in no_sql {
        assert_eq!(wrong_in(text), None, "{text}");
    }
}
