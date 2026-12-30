//! Migrations and models that add a column of sensitive data (Node's
//! `ProductionReview/SensitiveData/MigrationRules.ts` at `9d77202ce4e`).
//!
//! Data Security finds a new column of personal data, a password stored as it is, and card
//! numbers or security codes once a store's content scan reads them - after the migration ran
//! and the table filled. A pull request shows the column first, by its name, in the migration
//! that adds it or the model that declares it: SQL (CREATE TABLE, ALTER TABLE ... ADD), Rails,
//! Django, Alembic and SQLAlchemy, Sequelize, TypeORM, Knex, Prisma, Ecto, Entity Framework and
//! Liquibase.
//!
//! Each new column's name is read as a name in code is ([`SensitiveNameMatcher`]), and is a point
//! when it is a password with nothing in its name that says it is hashed (a change that hashes
//! passwords itself makes it a question, not a failure), a card's security code, a card number,
//! or any other kind of personal data the catalog or the project's own types name. Only what a
//! migration does is read: its down step is left out.

use std::collections::HashSet;
use std::sync::LazyLock;

use ou_ai::production_review::sensitive_report::{
    SensitiveDataColumn, SensitiveDataLeakKind, CARD_NUMBERS_READABLE_CHECK_ID,
    CARD_SECURITY_CODES_STORED_CHECK_ID, NEW_PERSONAL_DATA_COLUMN_CHECK_ID,
    PLAINTEXT_PASSWORDS_CHECK_ID, SENSITIVE_DATA_LIMITS,
};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::js::{JsStr, JsString};
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_sandbox::js::regexp::RegExpMatch;

use super::candidate::SensitiveDataCandidate;
use super::names::{
    highest_sensitivity, is_head_of, NamedDataType, SensitiveNameMatcher, SECRETS_AND_CREDENTIALS,
};
use super::patch::{
    extension_of, file_name_of_path, is_marked_not_sensitive, read_new_lines, PatchLine,
    PatchLineKind,
};
use super::words::describe_data_type;
use crate::data_security::risk::Sensitivity;
use crate::production_review::data_changes::{is_migration_path, DOWN_STEP};
use crate::production_review::js_regex::{group_text, JsPattern};

/// The words of a password's name.
const PASSWORD_HINTS: &[&[&str]] = &[
    &["password"],
    &["passwd"],
    &["pwd"],
    &["passphrase"],
    &["pass", "phrase"],
];

/// The words of a name that says it is hashed.
const HASHED_WORDS: &[&str] = &[
    "hash",
    "hashed",
    "digest",
    "crypt",
    "crypted",
    "encrypted",
    "enc",
    "bcrypt",
    "scrypt",
    "argon",
    "argon2",
    "pbkdf2",
    "salt",
    "salted",
    "sha",
    "sha256",
    "sha512",
    "hmac",
];

/// What a change that hashes passwords writes (`PASSWORD_HASHING_MARKERS`): a column named
/// `password` is then likely a hash, and a question rather than a failure.
pub const PASSWORD_HASHING_MARKERS: &[&str] = &[
    "bcrypt",
    "argon2",
    "scrypt",
    "pbkdf2",
    "password_hash(",
    "hashpw(",
    "make_password(",
    "has_secure_password",
    "devise",
    "passwordhasher",
    "hashpassword(",
    "hash_password(",
    "generate_password_hash(",
    "check_password_hash(",
    "password_verify(",
];

/// The card security code's own names: a "security code" alone may be a sign-in code.
const CARD_SECURITY_CODE_HINTS: &[&[&str]] = &[
    &["cvv"],
    &["cvc"],
    &["cvv2"],
    &["cvv", "2"],
    &["card", "verification"],
    &["card", "security", "code"],
];

const CARD_NUMBER_TYPE_ID: &str = "credit-card-number";
const CARD_SECURITY_CODE_TYPE_ID: &str = "card-verification-code";
const GENERIC_SECRET_TYPE_ID: &str = "generic-secret";

/// The SQL words a CREATE TABLE line starts with that are no column.
const NOT_COLUMN_WORDS: &[&str] = &[
    "constraint",
    "primary",
    "foreign",
    "unique",
    "check",
    "index",
    "key",
    "exclude",
    "like",
    "period",
    "fulltext",
    "spatial",
];

/// Rails' column types: t.string :ssn.
const RAILS_COLUMN_TYPES: &[&str] = &[
    "string",
    "text",
    "integer",
    "bigint",
    "float",
    "decimal",
    "numeric",
    "date",
    "datetime",
    "time",
    "timestamp",
    "boolean",
    "binary",
    "json",
    "jsonb",
    "uuid",
    "citext",
    "column",
    "inet",
];

/// A new column a line adds (`NewColumn`): its name, and the table it is added to when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewColumn {
    pub column: String,
    pub table: Option<String>,
}

/// A new column, with the line of the new lines it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewColumnAt {
    pub column: String,
    pub table: Option<String>,
    pub index: usize,
}

struct LinePattern {
    pattern: JsPattern,
    read: fn(&RegExpMatch) -> Option<NewColumn>,
}

fn column_alone(found: &RegExpMatch) -> Option<NewColumn> {
    Some(NewColumn {
        column: group_text(found, 1),
        table: None,
    })
}

fn table_then_column(found: &RegExpMatch) -> Option<NewColumn> {
    Some(NewColumn {
        column: group_text(found, 2),
        table: Some(group_text(found, 1)),
    })
}

/// `LINE_PATTERNS`: the column a line declares, in the ORM languages, each one line. SQL is read
/// across lines ([`read_sql_columns`]).
static LINE_PATTERNS: LazyLock<Vec<LinePattern>> = LazyLock::new(|| {
    let line = |source: &str, read: fn(&RegExpMatch) -> Option<NewColumn>| LinePattern {
        pattern: JsPattern::new(source, ""),
        read,
    };
    vec![
        // Alembic: op.add_column("customers", sa.Column("ssn", ...))
        line(
            r#"\bop\.add_column\(\s{0,10}["'](\w{1,120})["']\s{0,10},\s{0,10}(?:sa\.|sqlalchemy\.)?Column\(\s{0,10}["'](\w{1,120})["']"#,
            table_then_column,
        ),
        // Rails: add_column :customers, :ssn, :string
        line(
            r#"\badd_column\s{0,10}\(?\s{0,10}:?["']?(\w{1,120})["']?\s{0,10},\s{0,10}:?["']?(\w{1,120})["']?\s{0,10}(?:,|\)|$)"#,
            table_then_column,
        ),
        // Rails' create_table block: t.string :ssn
        line(
            r#"\bt\.(\w{1,30})\s{0,10}\(?\s{0,10}:?["']?(\w{1,120})"#,
            |found| {
                RAILS_COLUMN_TYPES
                    .contains(&group_text(found, 1).to_lowercase().as_str())
                    .then(|| NewColumn {
                        column: group_text(found, 2),
                        table: None,
                    })
            },
        ),
        // Django: ssn = models.CharField(...)
        line(
            r"^\s{0,40}(\w{1,120})\s{0,10}=\s{0,10}models\.\w{1,40}Field\(",
            column_alone,
        ),
        // Django's CreateModel: ("ssn", models.CharField(...))
        line(
            r#"\(\s{0,10}["'](\w{1,120})["']\s{0,10},\s{0,10}models\.\w{1,40}Field\("#,
            column_alone,
        ),
        // Alembic and SQLAlchemy: sa.Column("ssn", ...), Column('ssn', ...)
        line(r#"\bColumn\(\s{0,10}["'](\w{1,120})["']"#, column_alone),
        // SQLAlchemy's models: ssn = Column(...), ssn: Mapped[str] = mapped_column(...)
        line(
            r"^\s{0,40}(\w{1,120})\s{0,10}(?::\s{0,10}Mapped\[[^\]\n]{0,120}\]\s{0,10})?=\s{0,10}(?:db\.|sa\.|sqlalchemy\.)?(?:Column|mapped_column)\(",
            column_alone,
        ),
        // Sequelize: queryInterface.addColumn("customers", "ssn", {...})
        line(
            r#"\baddColumn\(\s{0,10}["'`](\w{1,120})["'`]\s{0,10},\s{0,10}["'`](\w{1,120})["'`]"#,
            table_then_column,
        ),
        // Sequelize's attributes: ssn: { type: DataTypes.STRING }, ssn: Sequelize.STRING
        line(
            r#"^\s{0,40}["']?(\w{1,120})["']?\s{0,10}:\s{0,10}(?:\{\s{0,10}type\s{0,10}:\s{0,10})?(?:DataTypes|Sequelize|DataType)\.[A-Z]\w{0,40}"#,
            column_alone,
        ),
        // TypeORM's migrations: new TableColumn({ name: "ssn", type: "varchar" })
        line(
            r#"\bname\s{0,10}:\s{0,10}["'`](\w{1,120})["'`]\s{0,10},\s{0,10}type\s{0,10}:"#,
            column_alone,
        ),
        // Knex: table.string("ssn")
        line(
            r#"\b(?:table|t)\.(?:string|text|integer|bigInteger|boolean|date|dateTime|datetime|timestamp|decimal|float|double|json|jsonb|uuid|binary|enu|enum|specificType|char|varchar)\(\s{0,10}["'`](\w{1,120})["'`]"#,
            column_alone,
        ),
        // Prisma: ssn String, in a model
        line(
            r"^\s{0,40}(\w{1,120})\s{1,40}(?:String|Int|BigInt|Float|Decimal|Boolean|DateTime|Json|Bytes)\b",
            column_alone,
        ),
        // Ecto: add :ssn, :string - field :ssn, :string
        line(
            r"\b(?:add|field)\s{1,10}:(\w{1,120})\s{0,10},\s{0,10}:\w{1,40}",
            column_alone,
        ),
        // Entity Framework's migrations: Ssn = table.Column<string>(...)
        line(
            r"\b(\w{1,120})\s{0,10}=\s{0,10}table\.Column<",
            column_alone,
        ),
        // Entity Framework: migrationBuilder.AddColumn<string>(name: "Ssn", table: "Customers")
        line(
            r#"\bAddColumn<\w{1,40}>\(\s{0,20}name:\s{0,10}"(\w{1,120})""#,
            column_alone,
        ),
        // Liquibase: <column name="ssn" type="varchar(11)"/>
        line(
            r#"<column\b[^>\n]{0,200}\bname\s{0,5}=\s{0,5}"(\w{1,120})""#,
            column_alone,
        ),
    ]
});

/// `TABLE_HEADERS`: a line that opens what a migration or a model declares columns for, and the
/// table it names - the columns its ORM declares under it, on lines that do not name a table
/// themselves, are that table's, until another such line or the hunk's end.
static TABLE_HEADERS: LazyLock<Vec<JsPattern>> = LazyLock::new(|| {
    [
        // Rails: create_table :customers do |t|, change_table "customers"
        r#"\b(?:create_table|change_table)\s{0,10}\(?\s{0,10}:?["']?(\w{1,120})"#,
        // Knex, Sequelize and TypeORM: createTable("customers", ...), alterTable(...),
        // knex.schema.table(...), queryRunner.addColumn("customers", new TableColumn(...))
        r#"\b(?:createTable|createTableIfNotExists|alterTable|table|addColumns?)\(\s{0,10}["'`](\w{1,120})["'`]"#,
        // Alembic: op.create_table("customers", ...), op.batch_alter_table("customers")
        r#"\b(?:create_table|batch_alter_table)\(\s{0,10}["'](\w{1,120})["']"#,
        // SQLAlchemy: __tablename__ = "customers"
        r#"\b__tablename__\s{0,10}=\s{0,10}["'](\w{1,120})["']"#,
        // Ecto: create table(:customers) do, alter table("customers") do
        r#"\b(?:create|alter)\s{1,10}table\(\s{0,10}:?["']?(\w{1,120})"#,
        // Ecto's schemas: schema "customers" do
        r#"^\s{0,40}schema\s{1,10}["'](\w{1,120})["']"#,
        // Liquibase: <createTable tableName="customers">, <addColumn tableName="customers">
        r#"\btableName\s{0,5}=\s{0,5}"(\w{1,120})""#,
        // TypeORM's entities: @Entity("customers"), @Entity({ name: "customers" })
        r#"@Entity\(\s{0,10}(?:\{\s{0,10}name\s{0,10}:\s{0,10})?["'`](\w{1,120})["'`]"#,
        // TypeORM's migrations: new Table({ name: "customers", ...
        r#"\bnew\s{1,10}Table\(\s{0,10}\{\s{0,10}name\s{0,10}:\s{0,10}["'`](\w{1,120})["'`]"#,
        // Prisma: model Customer {
        r"^\s{0,40}model\s{1,10}(\w{1,120})\s{0,10}\{",
    ]
    .into_iter()
    .map(|source| JsPattern::new(source, ""))
    .collect()
});

/// A call's own `name=` keyword, never another's (`model_name=`): Django's AddField on one line.
static OWN_NAME_KEYWORD: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r#"(?:^|[^\w])name\s{0,10}=\s{0,10}["'](\w{1,120})["']"#, ""));

/// Entity Framework's AddColumn, and one that names its column on its own line.
static ENTITY_FRAMEWORK_ADD_COLUMN: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r"\bAddColumn<", ""));
static ENTITY_FRAMEWORK_ADD_COLUMN_NAMED: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r"\bAddColumn<\w{1,40}>\(\s{0,20}name:", ""));

/// Django's AddField's name on a line of its own.
static ADD_FIELD_NAME: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r#"^\s{0,40}name\s{0,10}=\s{0,10}["'](\w{1,120})["']"#, ""));
/// Entity Framework's AddColumn's name on a line of its own.
static ENTITY_FRAMEWORK_NAME: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r#"^\s{0,40}name:\s{0,10}"(\w{1,120})""#, ""));

/// Django names a model's table after its app: accounts_customer.
static DJANGO_MODEL_HEADERS: LazyLock<Vec<JsPattern>> = LazyLock::new(|| {
    [
        // A migration's AddField, RemoveField, AlterField: model_name="customer"
        r#"\bmodel_name\s{0,10}=\s{0,10}["'](\w{1,120})["']"#,
        // A model: class Customer(models.Model):
        r"^\s{0,40}class\s{1,10}(\w{1,120})\s{0,10}\(\s{0,10}(?:models\.)?Model\s{0,10}\)",
    ]
    .into_iter()
    .map(|source| JsPattern::new(source, ""))
    .collect()
});

/// A header that names its table on one of the lines after it, and how far to look.
struct TableNamedBelow {
    opens: JsPattern,
    names: JsPattern,
    lines: usize,
    is_django_model: bool,
}

static TABLE_NAMED_BELOW: LazyLock<Vec<TableNamedBelow>> = LazyLock::new(|| {
    let below = |opens: &str, names: &str, lines: usize, is_django_model: bool| TableNamedBelow {
        opens: JsPattern::new(opens, ""),
        names: JsPattern::new(names, ""),
        lines,
        is_django_model,
    };
    vec![
        // Entity Framework: migrationBuilder.CreateTable(\n name: "Customers",
        below(
            r"\bCreateTable\(",
            r#"\bname:\s{0,10}"(\w{1,120})""#,
            3,
            false,
        ),
        // Entity Framework: AddColumn<string>(\n name: "Ssn",\n table: "Customers",
        below(
            r"\bAddColumn<",
            r#"\btable:\s{0,10}"(\w{1,120})""#,
            8,
            false,
        ),
        // Alembic: op.create_table(\n "customers",
        below(
            r"\bop\.create_table\(\s{0,10}$",
            r#"^\s{0,40}["'](\w{1,120})["']\s{0,10},?\s{0,10}$"#,
            2,
            false,
        ),
        // TypeORM: new Table({\n name: "customers",
        below(
            r"\bnew\s{1,10}Table\(\s{0,10}\{\s{0,10}$",
            r#"^\s{0,40}name\s{0,10}:\s{0,10}["'`](\w{1,120})["'`]"#,
            2,
            false,
        ),
        // Django: migrations.CreateModel(\n name="Customer",
        below(
            r"\bCreateModel\(",
            r#"(?:^|[^\w])name\s{0,10}=\s{0,10}["'](\w{1,120})["']"#,
            3,
            true,
        ),
    ]
});

/// `djangoTableOf`: the table Django gives a model of an app - the app's folder (the one a
/// migrations folder or a models module is in), then the model's name, in lower case. The
/// model's name alone where the path says no app.
pub fn django_table_of(path: &str, model: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let mut at = parts.iter().rposition(|part| *part == "migrations");
    if at.is_none() {
        at = parts.iter().rposition(|part| *part == "models");
    }
    if at.is_none() && parts.last() == Some(&"models.py") {
        at = Some(parts.len() - 1);
    }
    let app = at.filter(|at| *at > 0).map_or("", |at| parts[at - 1]);
    if app.is_empty() {
        model.to_lowercase()
    } else {
        format!("{app}_{}", model.to_lowercase())
    }
}

/// `readTablesInScope`: the table each of `lines` declares its columns for, by the lines that
/// open one above it in its hunk - none where none is open. Read from every line the change
/// shows, so a model whose class line is context above an added field still names its table.
pub fn read_tables_in_scope(lines: &[PatchLine], path: &str) -> Vec<Option<String>> {
    let mut tables = Vec::with_capacity(lines.len());
    let mut current: Option<String> = None;
    let mut hunk: Option<usize> = None;
    for (index, line) in lines.iter().enumerate() {
        if hunk != Some(line.hunk) {
            hunk = Some(line.hunk);
            current = None;
        }
        let text = line.text.as_str();
        if let Some(found) = TABLE_HEADERS.iter().find_map(|header| header.find(text)) {
            current = Some(group_text(&found, 1));
        }
        if let Some(found) = DJANGO_MODEL_HEADERS
            .iter()
            .find_map(|header| header.find(text))
        {
            current = Some(django_table_of(path, &group_text(&found, 1)));
        }
        for below in TABLE_NAMED_BELOW.iter() {
            if !below.opens.test(text) {
                continue;
            }
            let last = (lines.len() - 1).min(index + below.lines);
            for ahead in &lines[index..=last] {
                if Some(ahead.hunk) != hunk {
                    break;
                }
                if let Some(found) = below.names.find(&ahead.text) {
                    let name = group_text(&found, 1);
                    current = Some(if below.is_django_model {
                        django_table_of(path, &name)
                    } else {
                        name
                    });
                    break;
                }
            }
        }
        tables.push(current.clone());
    }
    tables
}

/// The words a property's declaration may start with: TypeORM's columns.
const PROPERTY_MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "readonly",
    "declare",
    "override",
];

fn is_name_character(code: u32) -> bool {
    matches!(code, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f)
}

/// `readPropertyName`: the name a class property declares (`public ssn?: string`), read word by
/// word - none for a line that declares none.
pub fn read_property_name(text: &str) -> Option<String> {
    let trimmed = js_trim(text);
    let word = trimmed
        .split(' ')
        .filter(|word| !word.is_empty())
        .find(|word| !PROPERTY_MODIFIERS.contains(word))?;
    let name: String = word
        .chars()
        .take_while(|character| is_name_character(u32::from(*character)))
        .collect();
    let rest = &word[name.len()..];
    (!name.is_empty()
        && name.len() <= 120
        && (rest.starts_with(':') || rest.starts_with("?:") || rest.starts_with("!:")))
    .then_some(name)
}

/// A name SQL writes and where it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SqlName {
    name: String,
    end: usize,
}

/// `readSqlName`: a name as SQL writes it - bare, or in "", `` or [] - and where it ends.
fn read_sql_name(text: JsStr<'_>, from: usize) -> Option<SqlName> {
    let mut index = from;
    while index < text.len() && matches!(text.at(index), Some(0x20 | 0x09)) {
        index += 1;
    }
    let open = text.at(index);
    if matches!(open, Some(0x22 | 0x60 | 0x5b)) {
        let close = if open == Some(0x5b) {
            0x5d
        } else {
            open.unwrap_or(0)
        };
        let end = text.index_of_unit(close, index + 1)?;
        if end - index > 121 {
            return None;
        }
        return Some(SqlName {
            name: text.slice(index + 1, end).to_string(),
            end: end + 1,
        });
    }
    let mut end = index;
    while end < text.len() && end - index <= 120 {
        let is_name = text
            .at(end)
            .is_some_and(|code| is_name_character(u32::from(code)) || code == 0x24);
        if !is_name {
            break;
        }
        end += 1;
    }
    (end > index).then(|| SqlName {
        name: text.slice(index, end).to_string(),
        end,
    })
}

/// `readTableName`: a table's name after CREATE TABLE or ALTER TABLE - its last part, schema
/// left off.
fn read_table_name(text: JsStr<'_>, from: usize) -> Option<SqlName> {
    let mut index = from;
    let lower = text.to_lower_case();
    for skip in ["if not exists", "if exists", "only"] {
        if let Some(at) = lower.as_js().index_of(skip, index) {
            if at >= index && lower.as_js().slice(index, at).trim().is_empty() {
                index = at + skip.len();
            }
        }
    }
    let mut read = read_sql_name(text, index);
    while let Some(name) = read.as_ref().filter(|name| text.at(name.end) == Some(0x2e)) {
        let Some(next) = read_sql_name(text, name.end + 1) else {
            break;
        };
        read = Some(next);
    }
    read
}

/// `readColumnDefinitions`: a CREATE TABLE's column definitions on one line, at the table's own
/// depth - each segment between commas that starts with a name and a type - and the depth the
/// line leaves.
fn read_column_definitions(text: &str, start_depth: i64) -> (Vec<String>, i64) {
    let mut columns = Vec::new();
    let mut depth = start_depth;
    let mut segment = String::new();
    let mut quote: Option<char> = None;
    let flush = |segment: &mut String, depth: i64, columns: &mut Vec<String>| {
        if depth == 1 {
            let units = JsString::from(segment.as_str());
            if let Some(name) = read_sql_name(units.as_js(), 0) {
                let rest = units.as_js().slice_from(name.end).trim().to_string();
                if !rest.is_empty()
                    && !NOT_COLUMN_WORDS.contains(&name.name.to_lowercase().as_str())
                    && !name.name.starts_with("--")
                {
                    columns.push(name.name);
                }
            }
        }
        segment.clear();
    };
    for character in text.chars() {
        if let Some(open) = quote {
            if character == open {
                quote = None;
            }
            if depth == 1 {
                segment.push(character);
            }
            continue;
        }
        if character == '\'' {
            quote = Some(character);
        }
        if character == '-' && segment.ends_with('-') {
            // A comment: the rest of the line says nothing a database does.
            segment.pop();
            break;
        }
        if character == '(' {
            depth += 1;
            continue;
        }
        if character == ')' {
            if depth == 1 {
                flush(&mut segment, depth, &mut columns);
            }
            depth -= 1;
            if depth <= 0 {
                return (columns, 0);
            }
            continue;
        }
        if character == ',' && depth == 1 {
            flush(&mut segment, depth, &mut columns);
            continue;
        }
        if depth == 1 {
            segment.push(character);
        }
    }
    if depth == 1 && !js_trim(&segment).is_empty() {
        flush(&mut segment, depth, &mut columns);
    }
    (columns, depth)
}

/// A column SQL adds, with the line it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlColumn {
    pub column: String,
    pub table: Option<String>,
    pub line: usize,
}

/// `readSqlColumns`: the columns SQL adds, line by line, with the line each is on - a CREATE
/// TABLE's definitions, across the lines its parentheses span, and each ALTER TABLE ... ADD
/// [COLUMN].
pub fn read_sql_columns(texts: &[&str]) -> Vec<SqlColumn> {
    let mut found = Vec::new();
    let mut create_table: Option<String> = None;
    let mut depth: i64 = 0;
    for (line, text) in texts.iter().enumerate() {
        let units = JsString::from(*text);
        let units = units.as_js();
        let lower = units.to_lower_case();
        if let Some(table) = &create_table {
            let (columns, left) = read_column_definitions(text, depth);
            for column in columns {
                found.push(SqlColumn {
                    column,
                    table: Some(table.clone()),
                    line,
                });
            }
            depth = left;
            if depth <= 0 {
                create_table = None;
            }
            continue;
        }
        if let Some(create) = lower.as_js().index_of("create table", 0) {
            let table = read_table_name(units, create + "create table".len());
            let open = table
                .as_ref()
                .and_then(|table| units.index_of("(", table.end));
            match (table, open) {
                (Some(table), Some(open)) => {
                    let (columns, left) =
                        read_column_definitions(&units.slice_from(open + 1).to_string(), 1);
                    for column in columns {
                        found.push(SqlColumn {
                            column,
                            table: Some(table.name.clone()),
                            line,
                        });
                    }
                    if left > 0 {
                        create_table = Some(table.name);
                        depth = left;
                    }
                }
                // CREATE TABLE customers on its own line, its "(" on the next.
                (Some(table), None) => {
                    create_table = Some(table.name);
                    depth = 0;
                }
                _ => {}
            }
            continue;
        }
        let Some(alter) = lower.as_js().index_of("alter table", 0) else {
            continue;
        };
        let Some(table) = read_table_name(units, alter + "alter table".len()) else {
            continue;
        };
        let mut from = table.end;
        while let Some(add) = lower.as_js().index_of("add ", from) {
            let mut at = add + "add ".len();
            for skip in ["column ", "if not exists "] {
                let rest = lower.as_js().slice_from(at).trim_start();
                if rest.starts_with(skip) {
                    at = lower.as_js().len() - rest.len() + skip.len();
                }
            }
            let name = read_sql_name(units, at);
            if let Some(name) = name
                .as_ref()
                .filter(|name| !NOT_COLUMN_WORDS.contains(&name.name.to_lowercase().as_str()))
            {
                found.push(SqlColumn {
                    column: name.name.clone(),
                    table: Some(table.name.clone()),
                    line,
                });
            }
            from = name.map_or(at, |name| name.end);
        }
    }
    found
}

/// `isModelPath`: whether the file declares a model - its columns are new ones when added.
pub fn is_model_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    let name = file_name_of_path(path);
    let extension = extension_of(path);
    name == "models.py"
        || name == "schema.prisma"
        || extension == "prisma"
        || name.ends_with(".entity.ts")
        || name.ends_with(".entity.js")
        || name.ends_with(".model.ts")
        || name.ends_with(".model.js")
        || (lower.contains("/models/")
            && ["py", "rb", "ts", "js", "ex", "exs", "cs"].contains(&extension.as_str()))
        || (lower.contains("/migrations/") && extension == "cs")
}

/// `readNewColumns`: the new columns of a file's added lines, each with its line in
/// `new_lines` - the SQL ones, and those each ORM declares.
pub fn read_new_columns(new_lines: &[PatchLine], path: &str) -> Vec<NewColumnAt> {
    let mut columns: Vec<NewColumnAt> = Vec::new();
    let mut added: Vec<(&str, usize)> = Vec::new();
    for (index, line) in new_lines.iter().enumerate() {
        if line.kind != PatchLineKind::Added {
            continue;
        }
        // A migration's down step undoes it: nothing from there on is read.
        if DOWN_STEP.test(&line.text) {
            break;
        }
        added.push((line.text.as_str(), index));
    }
    let texts: Vec<&str> = added.iter().map(|(text, _)| *text).collect();
    for sql in read_sql_columns(&texts) {
        columns.push(NewColumnAt {
            column: sql.column,
            table: sql.table,
            index: added[sql.line].1,
        });
    }
    let mut is_after_column_decorator = false;
    let mut add_field_lines: u32 = 0;
    let mut add_column_lines: u32 = 0;
    for (text, index) in &added {
        let (text, index) = (*text, *index);
        for line_pattern in LINE_PATTERNS.iter() {
            if let Some(column) = line_pattern
                .pattern
                .find(text)
                .and_then(|found| (line_pattern.read)(&found))
            {
                columns.push(NewColumnAt {
                    column: column.column,
                    table: column.table,
                    index,
                });
                break;
            }
        }
        // TypeORM: @Column(...) on its line, the property on the next.
        if is_after_column_decorator {
            if let Some(property) = read_property_name(text) {
                push_column(&mut columns, property, index);
                is_after_column_decorator = false;
            }
        }
        if text.contains("@Column(") || text.contains("@PrimaryColumn(") {
            let after = text.find(')').map_or(text, |at| &text[at + 1..]);
            match read_property_name(after) {
                Some(property) => push_column(&mut columns, property, index),
                None => is_after_column_decorator = true,
            }
        }
        // Django's AddField: its name on its line, or on one of the lines after it.
        if text.contains("AddField(") {
            match OWN_NAME_KEYWORD.find(text) {
                Some(name) => {
                    push_column(&mut columns, group_text(&name, 1), index);
                    add_field_lines = 0;
                }
                None => add_field_lines = 6,
            }
        } else if add_field_lines > 0 {
            add_field_lines -= 1;
            if let Some(name) = ADD_FIELD_NAME.find(text) {
                push_column(&mut columns, group_text(&name, 1), index);
                add_field_lines = 0;
            }
        }
        // Entity Framework's AddColumn written across lines: its name on one after it.
        if ENTITY_FRAMEWORK_ADD_COLUMN.test(text) {
            add_column_lines = if ENTITY_FRAMEWORK_ADD_COLUMN_NAMED.test(text) {
                0
            } else {
                4
            };
        } else if add_column_lines > 0 {
            add_column_lines -= 1;
            if let Some(name) = ENTITY_FRAMEWORK_NAME.find(text) {
                push_column(&mut columns, group_text(&name, 1), index);
                add_column_lines = 0;
            }
        }
    }
    // A column whose own line names no table: the one its block opened.
    let tables = read_tables_in_scope(new_lines, path);
    // Each column once, the first line that names it.
    let mut seen: HashSet<String> = HashSet::new();
    columns
        .into_iter()
        .filter(|column| {
            seen.insert(format!(
                "{}\u{0}{}",
                column.index,
                column.column.to_lowercase()
            ))
        })
        .map(|column| match column.table {
            Some(_) => column,
            None => NewColumnAt {
                table: tables.get(column.index).cloned().flatten(),
                ..column
            },
        })
        .collect()
}

/// A column whose own line names no table.
fn push_column(columns: &mut Vec<NewColumnAt>, column: String, index: usize) {
    columns.push(NewColumnAt {
        column,
        table: None,
        index,
    });
}

/// `isPlaintextPasswordName`: whether a column's name is a password's, with nothing in it saying
/// it is hashed.
pub fn is_plaintext_password_name(name: &str) -> bool {
    let words = SensitiveNameMatcher::words_of(name);
    if words
        .iter()
        .any(|word| HASHED_WORDS.contains(&word.as_str()))
    {
        return false;
    }
    PASSWORD_HINTS
        .iter()
        .any(|hint| is_head_of(&words, hint, false))
}

/// `isCardSecurityCodeName`.
pub fn is_card_security_code_name(name: &str) -> bool {
    let words = SensitiveNameMatcher::words_of(name);
    CARD_SECURITY_CODE_HINTS
        .iter()
        .any(|hint| is_head_of(&words, hint, false))
}

fn catalog_type(id: &str) -> Option<NamedDataType> {
    built_in_data_type(id).map(|info| NamedDataType {
        id: info.id.to_string(),
        name: info.name.to_string(),
        sensitivity: Sensitivity::parse(info.sensitivity).unwrap_or_default(),
        category: Some(info.category.to_string()),
    })
}

/// What [`find_sensitive_columns`] reads.
#[derive(Debug, Clone, Copy)]
pub struct ColumnsInput<'a> {
    pub path: &'a str,
    pub lines: &'a [PatchLine],
    pub matcher: &'a SensitiveNameMatcher,
    /// The change hashes passwords somewhere: a password column is a question.
    pub hashes_passwords: bool,
}

/// `findSensitiveColumns`: the candidates of one migration or model - the new columns whose
/// names say they hold sensitive data.
pub fn find_sensitive_columns(input: ColumnsInput<'_>) -> Vec<SensitiveDataCandidate> {
    if !is_migration_path(input.path) && !is_model_path(input.path) {
        return Vec::new();
    }
    let new_lines = read_new_lines(input.lines);
    let mut candidates = Vec::new();
    for found in read_new_columns(&new_lines, input.path) {
        if is_marked_not_sensitive(&new_lines, found.index) {
            continue;
        }
        let line = &new_lines[found.index];
        let column = utf16_prefix(&found.column, SENSITIVE_DATA_LIMITS.max_subject_length);
        if let Some(candidate) = to_candidate(&input, line, column, found.table.as_deref()) {
            candidates.push(candidate);
        }
    }
    candidates
}

fn to_candidate(
    input: &ColumnsInput<'_>,
    line: &PatchLine,
    column: &str,
    table: Option<&str>,
) -> Option<SensitiveDataCandidate> {
    let of_table = table.map_or(String::new(), |table| format!(" to `{table}`"));
    let base = SensitiveDataCandidate {
        line: line.new_line,
        line_text: line.text.clone(),
        subject: column.to_string(),
        where_: table
            .map(|table| utf16_prefix(table, SENSITIVE_DATA_LIMITS.max_subject_length).to_string()),
        ..SensitiveDataCandidate::new(SensitiveDataLeakKind::Migration, "", input.path)
    };
    if is_card_security_code_name(column) {
        return Some(SensitiveDataCandidate {
            check_id: CARD_SECURITY_CODES_STORED_CHECK_ID.to_string(),
            column: Some(SensitiveDataColumn::CardSecurityCode),
            data_types: catalog_type(CARD_SECURITY_CODE_TYPE_ID).into_iter().collect(),
            sensitivity: Sensitivity::Restricted,
            is_blocking: true,
            text: format!("Adds the column `{column}`{of_table}, for a card's security code, which may never be stored once a payment is authorized (PCI DSS)."),
            fix: "Remove the column: hand the code to your payment provider, and keep nothing of it.".to_string(),
            ..base
        });
    }
    if is_plaintext_password_name(column) {
        return Some(SensitiveDataCandidate {
            check_id: PLAINTEXT_PASSWORDS_CHECK_ID.to_string(),
            column: Some(SensitiveDataColumn::PlaintextPassword),
            data_types: catalog_type(GENERIC_SECRET_TYPE_ID).into_iter().collect(),
            sensitivity: Sensitivity::Restricted,
            is_blocking: !input.hashes_passwords,
            text: if input.hashes_passwords {
                format!("Adds the column `{column}`{of_table}, named for a password: if it holds a hash, as this change's hashing suggests, name it as one.")
            } else {
                format!("Adds the column `{column}`{of_table}, for a password stored as it is: nothing in its name or this change says it is hashed.")
            },
            fix: "Store a hash of the password - bcrypt, scrypt or Argon2 - in a column named for it, such as `password_hash`, never the password itself.".to_string(),
            ..base
        });
    }
    let types: Vec<NamedDataType> = input
        .matcher
        .match_name(column)
        .into_iter()
        // A secret's column is no personal data: its own check reads it.
        .filter(|named| {
            named.category.as_deref() != Some(SECRETS_AND_CREDENTIALS)
                && named.id != CARD_SECURITY_CODE_TYPE_ID
        })
        .collect();
    let first = types.first()?;
    if types.iter().any(|named| named.id == CARD_NUMBER_TYPE_ID) {
        return Some(SensitiveDataCandidate {
            check_id: CARD_NUMBERS_READABLE_CHECK_ID.to_string(),
            column: Some(SensitiveDataColumn::CardNumber),
            data_types: types.clone(),
            sensitivity: Sensitivity::Restricted,
            is_blocking: false,
            text: format!("Adds the column `{column}`{of_table}, for card numbers, readable to whoever reads the table."),
            fix: "Store your payment provider's token for the card, or only its last four digits, never the card number.".to_string(),
            ..base
        });
    }
    let sensitivity = highest_sensitivity(&types);
    let text = format!(
        "Adds the column `{column}`{of_table}, whose name says it holds {}.",
        describe_data_type(first)
    );
    Some(SensitiveDataCandidate {
        check_id: NEW_PERSONAL_DATA_COLUMN_CHECK_ID.to_string(),
        column: Some(SensitiveDataColumn::PersonalData),
        data_types: types,
        sensitivity,
        is_blocking: false,
        text,
        fix: if sensitivity == Sensitivity::Restricted {
            "Store it only if you must, encrypted or tokenized, and say in your record of processing what it is for."
        } else {
            "Store it only if you must, keep it only as long as it is needed, and say in your record of processing what it is for."
        }
        .to_string(),
        ..base
    })
}

#[cfg(test)]
mod tests {
    use super::super::patch::read_patch_lines;
    use super::*;

    fn patch_of(lines: &[&str]) -> String {
        let mut patch = vec![format!("@@ -0,0 +1,{} @@", lines.len())];
        patch.extend(lines.iter().map(|line| format!("+{line}")));
        patch.join("\n")
    }

    fn columns_in(
        path: &str,
        lines: &[&str],
        hashes_passwords: bool,
    ) -> Vec<SensitiveDataCandidate> {
        let matcher = SensitiveNameMatcher::default();
        let patch = read_patch_lines(Some(&patch_of(lines)));
        find_sensitive_columns(ColumnsInput {
            path,
            lines: &patch,
            matcher: &matcher,
            hashes_passwords,
        })
    }

    fn subjects_in(path: &str, lines: &[&str]) -> Vec<String> {
        columns_in(path, lines, false)
            .into_iter()
            .map(|point| point.subject)
            .collect()
    }

    fn tables_of(path: &str, lines: &[&str]) -> Vec<String> {
        columns_in(path, lines, false)
            .into_iter()
            .map(|point| {
                format!(
                    "{} -> {}",
                    point.subject,
                    point.where_.unwrap_or_else(|| "(none)".to_string())
                )
            })
            .collect()
    }

    #[test]
    fn every_pattern_compiles() {
        for line in LINE_PATTERNS.iter() {
            assert!(line.pattern.compiles(), "{:?}", line.pattern);
        }
        for pattern in TABLE_HEADERS.iter().chain(DJANGO_MODEL_HEADERS.iter()) {
            assert!(pattern.compiles(), "{pattern:?}");
        }
        for below in TABLE_NAMED_BELOW.iter() {
            assert!(below.opens.compiles() && below.names.compiles());
        }
        for pattern in [
            &*OWN_NAME_KEYWORD,
            &*ENTITY_FRAMEWORK_ADD_COLUMN,
            &*ENTITY_FRAMEWORK_ADD_COLUMN_NAMED,
            &*ADD_FIELD_NAME,
            &*ENTITY_FRAMEWORK_NAME,
        ] {
            assert!(pattern.compiles(), "{pattern:?}");
        }
    }

    #[test]
    fn a_migration_adding_customer_ssn_is_a_point_at_its_line_of_its_table() {
        let points = columns_in(
            "db/migrate/20261120_add_ssn_to_customers.rb",
            &[
                "class AddSsnToCustomers < ActiveRecord::Migration[7.1]",
                "  def change",
                "    add_column :customers, :customer_ssn, :string",
                "  end",
                "end",
            ],
            false,
        );
        assert_eq!(points.len(), 1);
        let point = &points[0];
        assert_eq!(point.kind, SensitiveDataLeakKind::Migration);
        assert_eq!(point.check_id, "new-personal-data-column");
        assert_eq!(point.column, Some(SensitiveDataColumn::PersonalData));
        assert_eq!(point.line, 3);
        assert_eq!(point.subject, "customer_ssn");
        assert_eq!(point.where_.as_deref(), Some("customers"));
        assert_eq!(point.sensitivity, Sensitivity::Restricted);
        assert!(!point.is_blocking);
        assert_eq!(point.text, "Adds the column `customer_ssn` to `customers`, whose name says it holds a US Social Security number.");
        assert!(point.fix.contains("encrypted or tokenized"));
    }

    #[test]
    fn a_password_column_stored_as_it_is_can_fail_the_check_and_is_a_question_beside_hashing() {
        let lines = [
            "def upgrade():",
            "    op.add_column('api_users', sa.Column('password', sa.String(255)))",
        ];
        let points = columns_in(
            "db/migrations/2026_11_20_add_api_password.py",
            &lines,
            false,
        );
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].check_id, "plaintext-passwords");
        assert_eq!(
            points[0].column,
            Some(SensitiveDataColumn::PlaintextPassword)
        );
        assert_eq!(points[0].subject, "password");
        assert_eq!(points[0].where_.as_deref(), Some("api_users"));
        assert!(points[0].is_blocking);
        assert!(points[0].text.contains("stored as it is"));
        assert!(points[0].fix.contains("password_hash"));
        let hashed = columns_in("db/migrations/2026_11_20_add_api_password.py", &lines, true);
        assert_eq!(hashed.len(), 1);
        assert!(!hashed[0].is_blocking);
        assert!(hashed[0].text.contains("name it as one"));
        assert!(subjects_in(
            "db/migrate/20261120_add_password_hash.rb",
            &[
                "class AddPasswordHash < ActiveRecord::Migration[7.1]",
                "  def change",
                "    add_column :users, :password_hash, :string",
                "  end",
                "end",
            ]
        )
        .is_empty());
        for (name, is_plain) in [
            ("password", true),
            ("user_password", true),
            ("passwd", true),
            ("password_hash", false),
            ("hashed_password", false),
            ("encrypted_password", false),
            ("password_digest", false),
            ("password_reset_token", false),
            ("password_changed_at", false),
        ] {
            assert_eq!(is_plaintext_password_name(name), is_plain, "{name}");
        }
    }

    #[test]
    fn card_numbers_and_security_codes_but_not_their_last_four_digits() {
        let points = columns_in(
            "payments/models.py",
            &[
                "class SavedCard(models.Model):",
                "    card_number = models.CharField(max_length=19)",
                "    cvv = models.CharField(max_length=4)",
                "    card_last4 = models.CharField(max_length=4)",
            ],
            false,
        );
        let read: Vec<(&str, &str, bool)> = points
            .iter()
            .map(|point| {
                (
                    point.subject.as_str(),
                    point.check_id.as_str(),
                    point.is_blocking,
                )
            })
            .collect();
        assert_eq!(
            read,
            vec![
                ("card_number", "card-numbers-readable", false),
                ("cvv", "card-security-codes-stored", true),
            ]
        );
        for (name, is_code) in [
            ("cvv", true),
            ("cvc", true),
            ("card_cvv", true),
            ("card_security_code", true),
            ("cvv2", true),
            ("security_code", false),
            ("cvv_checked", false),
        ] {
            assert_eq!(is_card_security_code_name(name), is_code, "{name}");
        }
    }

    #[test]
    fn each_way_a_column_is_declared() {
        let cases: Vec<(&str, Vec<&str>, Vec<&str>)> = vec![
            (
                "db/migrations/V12__add_email.sql",
                vec!["ALTER TABLE customers ADD COLUMN email VARCHAR(255);"],
                vec!["email"],
            ),
            (
                "migrations/0007_patients.sql",
                vec![
                    "CREATE TABLE patients (",
                    "  id SERIAL PRIMARY KEY,",
                    "  date_of_birth DATE NOT NULL,",
                    "  phone_number TEXT",
                    ");",
                ],
                vec!["date_of_birth", "phone_number"],
            ),
            (
                "db/migrate/20261120_create_contacts.rb",
                vec![
                    "create_table :contacts do |t|",
                    "  t.string :email",
                    "  t.integer :age",
                    "end",
                ],
                vec!["email"],
            ),
            (
                "app/migrations/0012_customer_phone.py",
                vec![
                    "migrations.AddField(",
                    "    model_name='customer',",
                    "    name='phone_number',",
                    "    field=models.CharField(max_length=20),",
                    "),",
                ],
                vec!["phone_number"],
            ),
            (
                "app/models/customer.py",
                vec![
                    "class Customer(Base):",
                    "    email: Mapped[str] = mapped_column(String(255))",
                    "    plan = Column(String(20))",
                ],
                vec!["email"],
            ),
            (
                "migrations/20261120-add-email.js",
                vec![
                    "await queryInterface.addColumn('customers', 'email', {",
                    "  type: Sequelize.STRING,",
                    "});",
                ],
                vec!["email"],
            ),
            (
                "src/customer/customer.entity.ts",
                vec![
                    "  @Column()",
                    "  email: string;",
                    "",
                    "  @Column({ nullable: true }) plan: string;",
                ],
                vec!["email"],
            ),
            (
                "prisma/schema.prisma",
                vec![
                    "model Customer {",
                    "  id          Int      @id",
                    "  dateOfBirth DateTime",
                    "}",
                ],
                vec!["dateOfBirth"],
            ),
        ];
        for (path, lines, subjects) in cases {
            assert_eq!(subjects_in(path, &lines), subjects, "{path}");
        }
    }

    #[test]
    fn a_down_step_a_marked_column_another_file_and_a_shown_line_add_nothing() {
        assert!(subjects_in(
            "db/migrations/2026_11_20_email.py",
            &[
                "def upgrade():",
                "    op.add_column('customers', sa.Column('plan', sa.String(20)))",
                "",
                "def downgrade():",
                "    op.add_column('customers', sa.Column('email', sa.String(255)))",
            ]
        )
        .is_empty());
        assert!(subjects_in(
            "db/migrations/V13__support_email.sql",
            &[
                "-- oneuptime:not-sensitive: the support inbox's address, not a person's",
                "ALTER TABLE settings ADD COLUMN support_email TEXT;",
            ]
        )
        .is_empty());
        assert!(subjects_in("src/signup.ts", &["const customer_ssn = form.ssn;"]).is_empty());
        let shown = read_new_lines(&read_patch_lines(Some(
            "@@ -1,2 +1,2 @@\n ALTER TABLE customers ADD COLUMN email TEXT;\n+ALTER TABLE customers ADD COLUMN plan TEXT;",
        )));
        let columns: Vec<String> = read_new_columns(&shown, "")
            .into_iter()
            .map(|column| column.column)
            .collect();
        assert_eq!(columns, vec!["plan"]);
        for (path, is_model) in [
            ("app/models.py", true),
            ("prisma/schema.prisma", true),
            ("src/users/user.entity.ts", true),
            ("app/models/user.rb", true),
            ("src/services/user.ts", false),
        ] {
            assert_eq!(is_model_path(path), is_model, "{path}");
        }
    }

    #[test]
    fn lines_the_author_wrote_are_read_in_line_with_them() {
        for (first, rest) in [
            ("CREATE TABLE a (", "x ".repeat(400)),
            ("add_column :a, :b", ":".repeat(900)),
            ("sa.Column(", "'".repeat(900)),
        ] {
            let line = format!("{first}{rest}");
            crate::production_review::assert_in_line_with_input(
                first,
                &|count| vec![line.clone(); count],
                1000,
                &|lines| {
                    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
                    columns_in("db/migrations/V1__x.sql", &lines, false);
                },
            );
        }
    }

    #[test]
    fn the_table_a_column_is_added_to() {
        let cases: Vec<(&str, Vec<&str>, Vec<&str>)> = vec![
            (
                "db/migrations/20261124_add_customer_ssn.sql",
                vec!["ALTER TABLE public.customers ADD COLUMN customer_ssn VARCHAR(11);"],
                vec!["customer_ssn -> customers"],
            ),
            (
                "db/migrations/20261124_two_tables.sql",
                vec![
                    "CREATE TABLE patients (",
                    "  id SERIAL PRIMARY KEY,",
                    "  date_of_birth DATE",
                    ");",
                    "ALTER TABLE orders ADD COLUMN billing_email TEXT;",
                ],
                vec!["date_of_birth -> patients", "billing_email -> orders"],
            ),
            (
                "db/migrate/20261124_add_ssn.rb",
                vec!["add_column :customers, :customer_ssn, :string"],
                vec!["customer_ssn -> customers"],
            ),
            (
                "db/migrate/20261124_create_customers.rb",
                vec![
                    "create_table :customers do |t|",
                    "  t.string :name",
                    "  t.string :customer_ssn",
                    "end",
                ],
                vec!["customer_ssn -> customers"],
            ),
            (
                "db/migrate/20261124_two.rb",
                vec![
                    "create_table :customers do |t|",
                    "  t.string :ssn",
                    "end",
                    "change_table :orders do |t|",
                    "  t.string :billing_email",
                    "end",
                ],
                vec!["ssn -> customers", "billing_email -> orders"],
            ),
            (
                "migrations/20261124_customers.js",
                vec![
                    "exports.up = (knex) => knex.schema.createTable(\"customers\", (table) => {",
                    "  table.string(\"date_of_birth\");",
                    "});",
                ],
                vec!["date_of_birth -> customers"],
            ),
            (
                "migrations/20261124_orders.js",
                vec![
                    "await knex.schema.alterTable(\"orders\", (t) => {",
                    "  t.string(\"billing_email\");",
                    "});",
                ],
                vec!["billing_email -> orders"],
            ),
            (
                "migrations/20261124-create-customers.js",
                vec![
                    "await queryInterface.createTable(\"customers\", {",
                    "  ssn: { type: Sequelize.STRING },",
                    "});",
                ],
                vec!["ssn -> customers"],
            ),
            (
                "src/migrations/1700000000000-AddSsn.ts",
                vec!["await queryRunner.addColumn(\"customers\", new TableColumn({ name: \"ssn\", type: \"varchar\" }));"],
                vec!["ssn -> customers"],
            ),
            (
                "src/entities/Customer.entity.ts",
                vec![
                    "@Entity(\"customers\")",
                    "export class Customer {",
                    "  @Column()",
                    "  public ssn!: string;",
                    "}",
                ],
                vec!["ssn -> customers"],
            ),
            (
                "src/entities/Customer.entity.ts",
                vec![
                    "@Entity({ name: \"customers\" })",
                    "export class Customer {",
                    "  @Column()",
                    "  public ssn!: string;",
                    "}",
                ],
                vec!["ssn -> customers"],
            ),
            (
                "alembic/versions/2026_add_ssn.py",
                vec![
                    "def upgrade():",
                    "    op.create_table(",
                    "        \"customers\",",
                    "        sa.Column(\"ssn\", sa.String(11)),",
                    "    )",
                ],
                vec!["ssn -> customers"],
            ),
            (
                "alembic/versions/2026_batch.py",
                vec![
                    "def upgrade():",
                    "    with op.batch_alter_table(\"customers\") as batch_op:",
                    "        batch_op.add_column(sa.Column(\"date_of_birth\", sa.Date()))",
                ],
                vec!["date_of_birth -> customers"],
            ),
            (
                "app/models.py",
                vec![
                    "class Customer(Base):",
                    "    __tablename__ = \"customers\"",
                    "    ssn = Column(String(11))",
                ],
                vec!["ssn -> customers"],
            ),
            (
                "accounts/migrations/0002_customer_ssn.py",
                vec![
                    "migrations.AddField(",
                    "    model_name=\"customer\",",
                    "    name=\"ssn\",",
                    "    field=models.CharField(max_length=11, null=True),",
                    "),",
                ],
                vec!["ssn -> accounts_customer"],
            ),
            (
                "accounts/migrations/0003_customer_dob.py",
                vec!["migrations.AddField(model_name=\"customer\", name=\"date_of_birth\", field=models.DateField(null=True)),"],
                vec!["date_of_birth -> accounts_customer"],
            ),
            (
                "accounts/migrations/0001_initial.py",
                vec![
                    "migrations.CreateModel(",
                    "    name=\"Customer\",",
                    "    fields=[",
                    "        (\"ssn\", models.CharField(max_length=11)),",
                    "    ],",
                    "),",
                ],
                vec!["ssn -> accounts_customer"],
            ),
            (
                "accounts/models.py",
                vec![
                    "class Customer(models.Model):",
                    "    ssn = models.CharField(max_length=11)",
                ],
                vec!["ssn -> accounts_customer"],
            ),
            (
                "priv/repo/migrations/20261124_add_ssn.exs",
                vec![
                    "defmodule Repo.Migrations.AddSsn do",
                    "  use Ecto.Migration",
                    "  def change do",
                    "    alter table(:customers) do",
                    "      add :ssn, :string",
                    "    end",
                    "  end",
                    "end",
                ],
                vec!["ssn -> customers"],
            ),
            (
                "src/Acme.Data/Migrations/20261124_AddSsn.cs",
                vec![
                    "migrationBuilder.AddColumn<string>(",
                    "    name: \"Ssn\",",
                    "    table: \"Customers\",",
                    "    nullable: true);",
                ],
                vec!["Ssn -> Customers"],
            ),
            (
                "src/Acme.Data/Migrations/20261124_AddDob.cs",
                vec!["migrationBuilder.AddColumn<DateTime>(name: \"DateOfBirth\", table: \"Customers\", nullable: true);"],
                vec!["DateOfBirth -> Customers"],
            ),
            (
                "src/Acme.Data/Migrations/20261124_CreateCustomers.cs",
                vec![
                    "migrationBuilder.CreateTable(",
                    "    name: \"Customers\",",
                    "    columns: table => new",
                    "    {",
                    "        Ssn = table.Column<string>(nullable: true),",
                    "    });",
                ],
                vec!["Ssn -> Customers"],
            ),
            (
                "db/changelog/2026-add-ssn.xml",
                vec![
                    "<changeSet id=\"1\" author=\"dana\">",
                    "  <addColumn tableName=\"customers\">",
                    "    <column name=\"ssn\" type=\"varchar(11)\"/>",
                    "  </addColumn>",
                    "</changeSet>",
                ],
                vec!["ssn -> customers"],
            ),
            (
                "prisma/schema.prisma",
                vec!["model Customer {", "  id  Int    @id", "  ssn String", "}"],
                vec!["ssn -> Customer"],
            ),
            (
                "app/models/customer.py",
                vec![
                    "class Customer(Base):",
                    "    email: Mapped[str] = mapped_column(String(255))",
                ],
                vec!["email -> (none)"],
            ),
        ];
        for (path, lines, tables) in cases {
            assert_eq!(tables_of(path, &lines), tables, "{path}: {lines:?}");
        }
    }

    #[test]
    fn a_block_a_hunk_opened_is_that_hunks_alone_and_context_still_names_a_table() {
        let matcher = SensitiveNameMatcher::default();
        let lines = read_patch_lines(Some(
            "@@ -1,2 +1,3 @@\n create_table :customers do |t|\n+  t.string :ssn\n end\n@@ -40,2 +41,3 @@\n t.timestamps\n+t.string :billing_email\n end",
        ));
        let points = find_sensitive_columns(ColumnsInput {
            path: "db/migrate/20261124_two.rb",
            lines: &lines,
            matcher: &matcher,
            hashes_passwords: false,
        });
        let read: Vec<(&str, Option<&str>)> = points
            .iter()
            .map(|point| (point.subject.as_str(), point.where_.as_deref()))
            .collect();
        assert_eq!(
            read,
            vec![("ssn", Some("customers")), ("billing_email", None)]
        );
        let model = read_patch_lines(Some(
            "@@ -10,2 +10,3 @@\n class Customer(models.Model):\n     name = models.CharField(max_length=80)\n+    date_of_birth = models.DateField(null=True)",
        ));
        let points = find_sensitive_columns(ColumnsInput {
            path: "accounts/models.py",
            lines: &model,
            matcher: &matcher,
            hashes_passwords: false,
        });
        assert_eq!(points[0].where_.as_deref(), Some("accounts_customer"));
    }

    #[test]
    fn django_names_a_models_table_after_its_app() {
        for (path, model, table) in [
            (
                "accounts/migrations/0002_ssn.py",
                "Customer",
                "accounts_customer",
            ),
            (
                "src/shop/orders/migrations/0001_initial.py",
                "Order",
                "orders_order",
            ),
            ("accounts/models.py", "Customer", "accounts_customer"),
            (
                "accounts/models/customer.py",
                "Customer",
                "accounts_customer",
            ),
            ("models.py", "Customer", "customer"),
        ] {
            assert_eq!(django_table_of(path, model), table, "{path}");
        }
        let line = |text: &str, hunk: usize| PatchLine {
            kind: PatchLineKind::Context,
            text: text.to_string(),
            new_line: 1,
            hunk,
        };
        assert_eq!(
            read_tables_in_scope(
                &[
                    line("create_table :customers do |t|", 0),
                    line("  t.string :ssn", 0),
                    line("end", 0),
                    line("  t.string :email", 1),
                ],
                "db/migrate/1_x.rb"
            ),
            vec![
                Some("customers".to_string()),
                Some("customers".to_string()),
                Some("customers".to_string()),
                None
            ]
        );
        assert_eq!(
            subjects_in(
                "priv/repo/migrations/20261124_add_ssn.exs",
                &["alter table(:customers) do", "  add :ssn, :string", "end"]
            ),
            vec!["ssn"]
        );
        assert_eq!(
            subjects_in(
                "db/changelog/2026-add-ssn.xml",
                &[
                    "<addColumn tableName=\"customers\">",
                    "  <column name=\"ssn\" type=\"varchar(11)\"/>",
                    "</addColumn>",
                ]
            ),
            vec!["ssn"]
        );
        assert_eq!(
            read_property_name("  public ssn?: string"),
            Some("ssn".to_string())
        );
        assert_eq!(read_property_name("  readonly"), None);
        assert_eq!(read_property_name("const x = 1"), None);

        // Quoted, backticked, bracketed, unclosed, and over-long SQL identifiers (`read_sql_name`).
        for (raw, expected) in [
            ("  \"ssn\" ", Some("ssn")),
            ("`customer_email`", Some("customer_email")),
            ("[phone_number]", Some("phone_number")),
            ("bare$col ", Some("bare$col")),
            ("\"unclosed", None),
            ("", None),
        ] {
            let units = JsString::from(raw);
            let parsed = read_sql_name(units.as_js(), 0);
            assert_eq!(parsed.as_ref().map(|s| s.name.as_str()), expected, "{raw}");
        }
        let too_long = JsString::from(format!("\"{}\"", "a".repeat(122)));
        assert_eq!(read_sql_name(too_long.as_js(), 0), None);
    }
}
