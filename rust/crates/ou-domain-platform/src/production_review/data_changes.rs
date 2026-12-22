//! What a pull request's migrations and dbt models change of a table (the readers of Node's
//! `ProductionReview/ProductionReviewDataImpact.ts` at `9d77202ce4e`).
//!
//! A migration that drops or renames a column breaks whatever reads it, and nobody sees that
//! until after the merge. The review reads the pull request's migrations - SQL files, and the
//! migrations of Rails, Django, Alembic, Sequelize, TypeORM and Knex - and its dbt models, for
//! what they change of a table: a table dropped or renamed, a column dropped, renamed or
//! retyped, a model rebuilt. Only what the change adds is read: a migration's down step, which
//! undoes it, is left out - here, and by the Sensitive data section's migration rules.
//!
//! All of it is text the pull request's author wrote, so every reader takes time in line with
//! it. Pure: no IO.

use std::collections::HashSet;
use std::sync::LazyLock;

use ou_ai::production_review::report::ProductionReviewDataChange;
use ou_code_host::hosts::types::CodeHostChangedFile;
use ou_data_classifier::js::JsString;
use ou_database_agent::js::{js_trim, utf16_len};

use super::js_regex::{group, group_text, JsPattern};

/// One change of a table a pull request makes (`PullRequestDataChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestDataChange {
    pub change: ProductionReviewDataChange,
    pub schema: Option<String>,
    pub table: String,
    pub column: Option<String>,
    pub new_name: Option<String>,
    pub path: String,
    /// A Django model's name: its table is the model's name after the app's.
    pub is_model_name: bool,
}

/// The changes of one pull request looked up (`MAX_CHANGES`).
pub const MAX_CHANGES: usize = 20;
/// The longest table name the review looks up (`MAX_NAME_LENGTH`).
pub const MAX_NAME_LENGTH: usize = 240;

/// A name as SQL writes it: bare, or quoted with "", `` or []. A quoted name holds at most
/// `MAX_NAME_LENGTH` characters, so a quote left open is read that far and no further.
static IDENT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "(?:\"[^\"]{{1,{MAX_NAME_LENGTH}}}\"|`[^`]{{1,{MAX_NAME_LENGTH}}}`|\\[[^\\]]{{1,{MAX_NAME_LENGTH}}}\\]|[A-Za-z_][A-Za-z0-9_$]*)"
    )
});
static QUALIFIED: LazyLock<String> =
    LazyLock::new(|| format!("{ident}(?:\\s*\\.\\s*{ident}){{0,2}}", ident = *IDENT));

static ALTER_TABLE: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        &format!(
            r"\bALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({})\s+([^;]*)",
            *QUALIFIED
        ),
        "i",
    )
});
static DROP_TABLE: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        &format!(
            r"\bDROP\s+(?:TABLE|VIEW|MATERIALIZED\s+VIEW)\s+(?:IF\s+EXISTS\s+)?({q}(?:\s*,\s*{q})*)",
            q = *QUALIFIED
        ),
        "i",
    )
});
static RENAME_TABLE_TO: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(&format!(r"^RENAME\s+TO\s+({})", *QUALIFIED), "i"));
static RENAME_COLUMN: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        &format!(r"^RENAME\s+(?:COLUMN\s+)?({i})\s+TO\s+({i})", i = *IDENT),
        "i",
    )
});
static DROP_COLUMN: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        &format!(r"^DROP\s+(COLUMN\s+)?(?:IF\s+EXISTS\s+)?({})", *IDENT),
        "i",
    )
});
static ALTER_COLUMN: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(&format!(r"^ALTER\s+(COLUMN\s+)?({})\s+(\w+)", *IDENT), "i"));
static MODIFY_COLUMN: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(&format!(r"^MODIFY\s+(?:COLUMN\s+)?({})", *IDENT), "i"));
static CHANGE_COLUMN: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        &format!(r"^CHANGE\s+(?:COLUMN\s+)?({i})\s+({i})", i = *IDENT),
        "i",
    )
});
static IDENT_ANYWHERE: LazyLock<JsPattern> = LazyLock::new(|| JsPattern::new(&IDENT, ""));

/// What may follow DROP in an ALTER TABLE without being a column.
const NOT_COLUMNS: &[&str] = &[
    "CONSTRAINT",
    "INDEX",
    "KEY",
    "PRIMARY",
    "FOREIGN",
    "CHECK",
    "PARTITION",
    "DEFAULT",
    "NOT",
    "TRIGGER",
    "IDENTITY",
    "EXPRESSION",
    "PERIOD",
    "SYSTEM",
];

/// What may follow ALTER COLUMN x without changing its type.
const NOT_TYPE_CHANGES: &[&str] = &["SET", "DROP", "ADD", "RESET", "OPTIONS", "RESTART"];

/// `DOWN_STEP`: the step that undoes a migration - everything from it on is left out.
pub static DOWN_STEP: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        r"\b(?:public\s+)?(?:async\s+)?down\s*\(|\bdef\s+down(?:grade)?\b|\bdown\s*:\s*(?:async\s*)?(?:\(|function)|\bexports\.down\b|--\s*\+migrate\s+down|--\s*migrate:down",
        "i",
    )
});

static MIGRATION_DIRECTORY: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        r"(^|\/)(migrations?|migrate|schemamigrations|flyway|liquibase|alembic|versions|changelogs?|ddl)(\/)",
        "i",
    )
});
static DBT_OTHER: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r"(^|\/)(macros|tests|analyses|seeds|snapshots)\/", "i"));
static SQL_FILE: LazyLock<JsPattern> = LazyLock::new(|| JsPattern::new(r"\.sql$", "i"));
static MODELS_FOLDER: LazyLock<JsPattern> = LazyLock::new(|| JsPattern::new(r"\/models\/", "i"));
/// Flyway's undo migrations, U<version>__<description>.sql.
static UNDO_NAME: LazyLock<JsPattern> = LazyLock::new(|| JsPattern::new(r"^U\d", "i"));
/// The down files of golang-migrate and dbmate.
static DOWN_FILE: LazyLock<JsPattern> = LazyLock::new(|| JsPattern::new(r"\.down\.sql$", "i"));
/// A Ruby symbol or a string: one of remove_columns' columns, never an option.
static SYMBOL_OR_STRING: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r#"^:?["']?\w+["']?$"#, ""));
/// Alembic's alter_column changing a type.
static TYPE_ARGUMENT: LazyLock<JsPattern> = LazyLock::new(|| JsPattern::new(r"\btype_\s*=", ""));
/// The languages a migration directory's migrations are read in.
static MIGRATION_LANGUAGE: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r"\.(rb|py|ts|js|mjs|cjs|exs|ex|xml)$", ""));
static JAVASCRIPT_FILE: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r"\.(ts|js|mjs|cjs)$", ""));
static NEW_COLUMN_NAME: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r#"new_column_name\s*=\s*["'](\w+)["']"#, ""));
/// The start of Alembic's alter_column, read on to its first ")" by hand (see
/// [`alembic_alter_columns`]).
static ALEMBIC_ALTER_COLUMN_HEAD: LazyLock<JsPattern> = LazyLock::new(|| {
    JsPattern::new(
        r#"\bop\.alter_column\(\s*["'](\w+)["']\s*,\s*["'](\w+)["']"#,
        "",
    )
});
static ALEMBIC_ALTER_COLUMN_OPENING: LazyLock<JsPattern> =
    LazyLock::new(|| JsPattern::new(r"\bop\.alter_column\(", ""));

/// A change a framework's call makes, before its path is known.
type Found = PullRequestDataChange;

/// One framework's call and what it changes.
struct FrameworkPattern {
    pattern: JsPattern,
    read: fn(&ou_sandbox::js::regexp::RegExpMatch) -> Vec<Found>,
}

/// `change`: a change of `qualified_table`, its schema read off its name.
fn change(
    kind: ProductionReviewDataChange,
    qualified_table: &str,
    column: Option<&str>,
    new_name: Option<&str>,
) -> Found {
    let parts = split_qualified(qualified_table);
    let table = parts
        .last()
        .filter(|table| !table.is_empty())
        .cloned()
        .unwrap_or_else(|| qualified_table.to_string());
    PullRequestDataChange {
        change: kind,
        schema: (parts.len() > 1).then(|| parts[parts.len() - 2].clone()),
        table,
        column: column.filter(|column| !column.is_empty()).map(unquote),
        new_name: new_name.filter(|name| !name.is_empty()).map(unquote),
        path: String::new(),
        is_model_name: false,
    }
}

fn model_change(found: Found) -> Found {
    PullRequestDataChange {
        is_model_name: true,
        ..found
    }
}

static RAILS: LazyLock<Vec<FrameworkPattern>> = LazyLock::new(|| {
    vec![
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\bremove_column[ \t]*(?:\([ \t]*)?:?["']?(\w+)["']?[ \t]*,[ \t]*:?["']?(\w+)"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::DropColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    None,
                )]
            },
        },
        // remove_columns :orders, :total, :coupon, type: :string - the columns, never an option.
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\bremove_columns[ \t]*(?:\([ \t]*)?:?["']?(\w+)["']?[ \t]*,([^\n]*)"#,
                "",
            ),
            read: |found| {
                let table = group_text(found, 1);
                group_text(found, 2)
                    .split(',')
                    .map(|part| without_closing_parenthesis(js_trim(part)))
                    .filter(|part| SYMBOL_OR_STRING.test(part))
                    .map(|part| {
                        let column: String = part
                            .chars()
                            .filter(|character| !matches!(character, ':' | '"' | '\''))
                            .collect();
                        change(
                            ProductionReviewDataChange::DropColumn,
                            &table,
                            Some(&column),
                            None,
                        )
                    })
                    .collect()
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\brename_column\s*(?:\(\s*)?:?["']?(\w+)["']?\s*,\s*:?["']?(\w+)["']?\s*,\s*:?["']?(\w+)"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::RenameColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    group(found, 3),
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\bchange_column\s*(?:\(\s*)?:?["']?(\w+)["']?\s*,\s*:?["']?(\w+)"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::AlterColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    None,
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(r#"\bdrop_table\s*(?:\(\s*)?:?["']?(\w+)"#, ""),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::DropTable,
                    &group_text(found, 1),
                    None,
                    None,
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\brename_table\s*(?:\(\s*)?:?["']?(\w+)["']?\s*,\s*:?["']?(\w+)"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::RenameTable,
                    &group_text(found, 1),
                    None,
                    group(found, 2),
                )]
            },
        },
    ]
});

static PYTHON: LazyLock<Vec<FrameworkPattern>> = LazyLock::new(|| {
    vec![
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\bop\.drop_column\(\s*["'](\w+)["']\s*,\s*["'](\w+)["']"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::DropColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    None,
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(r#"\bop\.drop_table\(\s*["'](\w+)["']"#, ""),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::DropTable,
                    &group_text(found, 1),
                    None,
                    None,
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\bop\.rename_table\(\s*["'](\w+)["']\s*,\s*["'](\w+)["']"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::RenameTable,
                    &group_text(found, 1),
                    None,
                    group(found, 2),
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"migrations\.RemoveField\(\s*model_name\s*=\s*["'](\w+)["']\s*,\s*name\s*=\s*["'](\w+)["']"#,
                "",
            ),
            read: |found| {
                vec![model_change(change(
                    ProductionReviewDataChange::DropColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    None,
                ))]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"migrations\.RenameField\(\s*model_name\s*=\s*["'](\w+)["']\s*,\s*old_name\s*=\s*["'](\w+)["']\s*,\s*new_name\s*=\s*["'](\w+)["']"#,
                "",
            ),
            read: |found| {
                vec![model_change(change(
                    ProductionReviewDataChange::RenameColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    group(found, 3),
                ))]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"migrations\.DeleteModel\(\s*name\s*=\s*["'](\w+)["']"#,
                "",
            ),
            read: |found| {
                vec![model_change(change(
                    ProductionReviewDataChange::DropTable,
                    &group_text(found, 1),
                    None,
                    None,
                ))]
            },
        },
    ]
});

/// Sequelize's queryInterface, TypeORM's queryRunner and Knex's schema builder.
static JAVASCRIPT: LazyLock<Vec<FrameworkPattern>> = LazyLock::new(|| {
    vec![
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\b(?:removeColumn|dropColumn)\(\s*["'`](\w+)["'`]\s*,\s*["'`](\w+)["'`]"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::DropColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    None,
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\brenameColumn\(\s*["'`](\w+)["'`]\s*,\s*["'`](\w+)["'`]\s*,\s*["'`](\w+)["'`]"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::RenameColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    group(found, 3),
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\bchangeColumn\(\s*["'`](\w+)["'`]\s*,\s*["'`](\w+)["'`]"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::AlterColumn,
                    &group_text(found, 1),
                    group(found, 2),
                    None,
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\b(?:dropTable|dropTableIfExists)\(\s*["'`](\w+)["'`]"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::DropTable,
                    &group_text(found, 1),
                    None,
                    None,
                )]
            },
        },
        FrameworkPattern {
            pattern: JsPattern::new(
                r#"\brenameTable\(\s*["'`](\w+)["'`]\s*,\s*["'`](\w+)["'`]"#,
                "",
            ),
            read: |found| {
                vec![change(
                    ProductionReviewDataChange::RenameTable,
                    &group_text(found, 1),
                    None,
                    group(found, 2),
                )]
            },
        },
    ]
});

/// `.replace(/\)\s*$/, "")`: a part without the ")" that closes its call.
fn without_closing_parenthesis(part: &str) -> &str {
    let end = part.trim_end_matches(ou_database_agent::js::is_js_white_space);
    end.strip_suffix(')').unwrap_or(part)
}

/// Alembic's `op.alter_column(...)` calls, as Node's
/// `\bop\.alter_column\(\s*["'](\w+)["']\s*,\s*["'](\w+)["']((?:(?!\bop\.alter_column\()[^)])*)\)`
/// finds them, read by hand: a call's arguments up to its first ")", never past the next
/// `op.alter_column(` - a call left open is no match, and the search goes on from the character
/// after its start. Each call's table, column and the rest of its arguments.
fn alembic_alter_columns(text: &str) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    let mut from = 0;
    // The first ")" at or after a position, kept while the reading has not passed it.
    let mut known_parenthesis: Option<(usize, Option<usize>)> = None;
    while let Some(head) = ALEMBIC_ALTER_COLUMN_HEAD.find_from(text, from) {
        let arguments = head.byte_end;
        let parenthesis = match known_parenthesis {
            Some((searched_from, at))
                if searched_from <= arguments && at.is_none_or(|at| at >= arguments) =>
            {
                at
            }
            _ => {
                let at = text[arguments..].find(')').map(|at| arguments + at);
                known_parenthesis = Some((arguments, at));
                at
            }
        };
        // No ")" is left: no call after this one closes either.
        let Some(parenthesis) = parenthesis else {
            break;
        };
        let next_opening = ALEMBIC_ALTER_COLUMN_OPENING
            .find_from(text, arguments)
            .map(|opening| opening.byte_start);
        if next_opening.is_none_or(|opening| parenthesis < opening) {
            found.push((
                group_text(&head, 1),
                group_text(&head, 2),
                text[arguments..parenthesis].to_string(),
            ));
            from = parenthesis + 1;
        } else {
            // The "o" of "op." is one byte.
            from = head.byte_start + 1;
        }
    }
    found
}

/// What Alembic's alter_column changes: a rename by its `new_column_name`, a type by its
/// `type_`, nothing else.
fn read_alembic_alter_column(table: &str, column: &str, arguments: &str) -> Option<Found> {
    if let Some(rename) = NEW_COLUMN_NAME.find(arguments) {
        return Some(change(
            ProductionReviewDataChange::RenameColumn,
            table,
            Some(column),
            group(&rename, 1),
        ));
    }
    TYPE_ARGUMENT.test(arguments).then(|| {
        change(
            ProductionReviewDataChange::AlterColumn,
            table,
            Some(column),
            None,
        )
    })
}

/// `unquote`: a name without its quotes - "orders", `orders` and [orders] are orders.
pub fn unquote(name: &str) -> String {
    let trimmed = js_trim(name);
    let is_quoted = utf16_len(trimmed) >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('`') && trimmed.ends_with('`'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']')));
    if is_quoted {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

/// `splitQualified`: db.schema.table as its parts, dots inside quotes kept.
pub fn split_qualified(value: &str) -> Vec<String> {
    IDENT_ANYWHERE
        .find_all(value)
        .iter()
        .map(|found| unquote(group(found, 0).unwrap_or_default()))
        .collect()
}

/// `splitActions`: an ALTER TABLE's actions, split on its commas - never one inside
/// parentheses.
fn split_actions(value: &str) -> Vec<String> {
    let mut actions = Vec::new();
    let mut depth: usize = 0;
    let mut current = String::new();
    for character in value.chars() {
        if character == '(' {
            depth += 1;
        } else if character == ')' {
            depth = depth.saturating_sub(1);
        }
        if character == ',' && depth == 0 {
            actions.push(js_trim(&current).to_string());
            current.clear();
            continue;
        }
        current.push(character);
    }
    actions.push(js_trim(&current).to_string());
    actions.retain(|action| !action.is_empty());
    actions
}

/// `readAlterAction`: what one ALTER TABLE action does to a table or one of its columns.
fn read_alter_action(table: &str, action: &str) -> Option<Found> {
    if let Some(rename) = RENAME_TABLE_TO.find(action) {
        return Some(change(
            ProductionReviewDataChange::RenameTable,
            table,
            None,
            group(&rename, 1),
        ));
    }
    if let Some(rename) = RENAME_COLUMN.find(action) {
        return Some(change(
            ProductionReviewDataChange::RenameColumn,
            table,
            group(&rename, 1),
            group(&rename, 2),
        ));
    }
    if let Some(drop) = DROP_COLUMN.find(action) {
        let has_column_word = group(&drop, 1).is_some_and(|word| !word.is_empty());
        let column = group_text(&drop, 2);
        return (has_column_word || !NOT_COLUMNS.contains(&column.to_uppercase().as_str())).then(
            || {
                change(
                    ProductionReviewDataChange::DropColumn,
                    table,
                    Some(&column),
                    None,
                )
            },
        );
    }
    if let Some(alter) = ALTER_COLUMN.find(action) {
        let next = group_text(&alter, 3).to_uppercase();
        if next == "TYPE" {
            return Some(change(
                ProductionReviewDataChange::AlterColumn,
                table,
                group(&alter, 2),
                None,
            ));
        }
        // SQL Server's ALTER COLUMN x NVARCHAR(50), with the COLUMN word.
        let has_column_word = group(&alter, 1).is_some_and(|word| !word.is_empty());
        return (has_column_word && !NOT_TYPE_CHANGES.contains(&next.as_str())).then(|| {
            change(
                ProductionReviewDataChange::AlterColumn,
                table,
                group(&alter, 2),
                None,
            )
        });
    }
    if let Some(modify) = MODIFY_COLUMN.find(action) {
        return Some(change(
            ProductionReviewDataChange::AlterColumn,
            table,
            group(&modify, 1),
            None,
        ));
    }
    if let Some(changed) = CHANGE_COLUMN.find(action) {
        let from = unquote(&group_text(&changed, 1));
        let to = unquote(&group_text(&changed, 2));
        return Some(if from.to_lowercase() == to.to_lowercase() {
            change(
                ProductionReviewDataChange::AlterColumn,
                table,
                Some(&from),
                None,
            )
        } else {
            change(
                ProductionReviewDataChange::RenameColumn,
                table,
                Some(&from),
                Some(&to),
            )
        });
    }
    None
}

/// `withoutSqlComments`: SQL without its comments, each one a space - `--` to its line's end,
/// then each block comment from its opening to the first close after it. A comment left open
/// stays, as it was written.
pub fn without_sql_comments(sql: &str) -> String {
    let mut text = String::with_capacity(sql.len());
    let mut rest = sql;
    while let Some(at) = rest.find("--") {
        text.push_str(&rest[..at]);
        text.push(' ');
        rest = &rest[at..];
        rest = rest.find('\n').map_or("", |end| &rest[end..]);
    }
    text.push_str(rest);
    let mut parts = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(opening) = text[from..].find("/*").map(|at| from + at) {
        // A comment left open: no opening after it closes either.
        let Some(close) = text[opening + 2..].find("*/").map(|at| opening + 2 + at) else {
            break;
        };
        parts.push_str(&text[from..opening]);
        parts.push(' ');
        from = close + 2;
    }
    parts.push_str(&text[from..]);
    parts
}

/// `readSqlChanges`: the SQL a migration runs, as its changes to tables and columns.
pub fn read_sql_changes(sql: &str) -> Vec<Found> {
    let mut changes = Vec::new();
    // Comments say nothing a database does.
    let text = without_sql_comments(sql);
    for alter in ALTER_TABLE.find_all(&text) {
        let table = group_text(&alter, 1);
        for action in split_actions(group(&alter, 2).unwrap_or_default()) {
            if let Some(found) = read_alter_action(&table, &action) {
                changes.push(found);
            }
        }
    }
    for drop in DROP_TABLE.find_all(&text) {
        for name in group_text(&drop, 1).split(',') {
            changes.push(change(
                ProductionReviewDataChange::DropTable,
                js_trim(name),
                None,
                None,
            ));
        }
    }
    changes
}

/// `readAddedText`: the lines a patch adds, as text - what the change brings, never what it
/// removes.
pub fn read_added_text(patch: Option<&str>) -> String {
    patch
        .unwrap_or_default()
        .split('\n')
        .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
        .map(|line| &line[1..])
        .collect::<Vec<_>>()
        .join("\n")
}

/// `lastLineBreak`: where a text's last line break - a character "." does not match - is.
fn last_line_break(text: &str) -> Option<usize> {
    text.char_indices()
        .rev()
        .find(|(_, character)| matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
        .map(|(at, _)| at)
}

/// `isDbtModelPath`: a dbt model - a .sql file inside a folder named models, with a name before
/// its ".sql" - read once, on the path's last line.
pub fn is_dbt_model_path(path: &str) -> bool {
    if !SQL_FILE.test(path) || DBT_OTHER.test(path) {
        return false;
    }
    // The path's start counts as a "/"; a line's start after a break does not.
    let line = match last_line_break(path) {
        Some(at) => path[at..]
            .chars()
            .next()
            .map_or(String::new(), |terminator| {
                path[at + terminator.len_utf8()..].to_string()
            }),
        None => format!("/{path}"),
    };
    MODELS_FOLDER.find(&line).is_some_and(|folder| {
        utf16_len(&line) as i64 - folder.utf16_index as i64 - "/models/".len() as i64
            > ".sql".len() as i64
    })
}

/// `isUndoFile`: Flyway's U<version>__ file by its own name, or a .down.sql.
fn is_undo_file(path: &str) -> bool {
    if DOWN_FILE.test(path) {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    UNDO_NAME.test(name)
        && SQL_FILE.test(name)
        && JsString::from(name).as_js().index_of("__", 2).is_some()
}

/// `isMigrationPath`: a SQL file, or a migration directory's migration - never an undo or down
/// file, nor a dbt model.
pub fn is_migration_path(path: &str) -> bool {
    if is_undo_file(path) || is_dbt_model_path(path) || DBT_OTHER.test(path) {
        return false;
    }
    let lower = path.to_lowercase();
    if lower.ends_with(".sql") {
        return true;
    }
    MIGRATION_LANGUAGE.test(&lower) && MIGRATION_DIRECTORY.test(&lower)
}

/// `readDataChanges`: what a pull request's migrations and dbt models change, in the order the
/// files list them, each change once.
pub fn read_data_changes(files: &[CodeHostChangedFile]) -> Vec<PullRequestDataChange> {
    let mut changes: Vec<PullRequestDataChange> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut keep = |found: PullRequestDataChange| {
        let key = [
            format!("{:?}", found.change),
            found.schema.clone().unwrap_or_default().to_lowercase(),
            found.table.to_lowercase(),
            found.column.clone().unwrap_or_default().to_lowercase(),
        ]
        .join("\u{0}");
        if !found.table.is_empty() && utf16_len(&found.table) <= MAX_NAME_LENGTH && seen.insert(key)
        {
            changes.push(found);
        }
    };
    for file in files {
        let Some(patch) = file.patch.as_deref().filter(|patch| !patch.is_empty()) else {
            continue;
        };
        if file.status == "removed" {
            continue;
        }
        let path = file.filename.as_str();
        if is_dbt_model_path(path) {
            let name = path.rsplit('/').next().unwrap_or_default();
            let model = if SQL_FILE.test(name) {
                &name[..name.len() - ".sql".len()]
            } else {
                name
            };
            if !model.is_empty() {
                keep(PullRequestDataChange {
                    change: ProductionReviewDataChange::ChangeModel,
                    schema: None,
                    table: model.to_string(),
                    column: None,
                    new_name: None,
                    path: path.to_string(),
                    is_model_name: false,
                });
            }
            continue;
        }
        if !is_migration_path(path) {
            continue;
        }
        let added = read_added_text(Some(patch));
        let forward = match DOWN_STEP.find(&added) {
            Some(down) => &added[..down.byte_start],
            None => added.as_str(),
        };
        let lower = path.to_lowercase();
        let with_path = |found: Found| PullRequestDataChange {
            path: path.to_string(),
            ..found
        };
        for found in read_sql_changes(forward) {
            keep(with_path(found));
        }
        let patterns: &[FrameworkPattern] = if lower.ends_with(".rb") {
            &RAILS
        } else if lower.ends_with(".py") {
            &PYTHON
        } else if JAVASCRIPT_FILE.test(&lower) {
            &JAVASCRIPT
        } else {
            &[]
        };
        for (index, language) in patterns.iter().enumerate() {
            for found in language.pattern.find_all(forward) {
                for read in (language.read)(&found) {
                    keep(with_path(read));
                }
            }
            // Alembic's alter_column, between Node's op.rename_table and RemoveField.
            if lower.ends_with(".py") && index == 2 {
                for (table, column, arguments) in alembic_alter_columns(forward) {
                    if let Some(read) = read_alembic_alter_column(&table, &column, &arguments) {
                        keep(with_path(read));
                    }
                }
            }
        }
    }
    changes.truncate(MAX_CHANGES);
    changes
}

/// `escapeRegExp`: `\` before each of `\ ^ $ . * + ? ( ) [ ] { } |`.
fn escape_reg_exp(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if "\\^$.*+?()[]{}|".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// `columnPattern`: a regular expression that finds a column's name as a whole word, in any
/// case, for ClickHouse's match() (RE2).
pub fn column_pattern(column: &str) -> String {
    format!("(?i)\\b{}\\b", escape_reg_exp(column))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(filename: &str, added: &[&str], status: &str) -> CodeHostChangedFile {
        CodeHostChangedFile {
            filename: filename.to_string(),
            previous_filename: None,
            status: status.to_string(),
            additions: added.len() as u64,
            deletions: 0,
            patch: Some(format!(
                "@@ -0,0 +1,{} @@\n{}",
                added.len(),
                added
                    .iter()
                    .map(|line| format!("+{line}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )),
        }
    }

    fn kinds(changes: &[PullRequestDataChange]) -> Vec<String> {
        changes
            .iter()
            .map(|found| {
                [
                    format!("{:?}", found.change),
                    match &found.schema {
                        Some(schema) => format!("{schema}.{}", found.table),
                        None => found.table.clone(),
                    },
                    found.column.clone().unwrap_or_default(),
                    found.new_name.clone().unwrap_or_default(),
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
            })
            .collect()
    }

    #[test]
    fn every_pattern_compiles() {
        for pattern in [
            &*ALTER_TABLE,
            &*DROP_TABLE,
            &*RENAME_TABLE_TO,
            &*RENAME_COLUMN,
            &*DROP_COLUMN,
            &*ALTER_COLUMN,
            &*MODIFY_COLUMN,
            &*CHANGE_COLUMN,
            &*IDENT_ANYWHERE,
            &*DOWN_STEP,
            &*MIGRATION_DIRECTORY,
            &*DBT_OTHER,
            &*SQL_FILE,
            &*MODELS_FOLDER,
            &*UNDO_NAME,
            &*DOWN_FILE,
            &*SYMBOL_OR_STRING,
            &*TYPE_ARGUMENT,
            &*MIGRATION_LANGUAGE,
            &*JAVASCRIPT_FILE,
            &*NEW_COLUMN_NAME,
            &*ALEMBIC_ALTER_COLUMN_HEAD,
            &*ALEMBIC_ALTER_COLUMN_OPENING,
        ] {
            assert!(pattern.compiles(), "{pattern:?}");
        }
        for language in [&*RAILS, &*PYTHON, &*JAVASCRIPT] {
            for framework in language {
                assert!(framework.pattern.compiles(), "{:?}", framework.pattern);
            }
        }
    }

    #[test]
    fn sql_files_and_migrations_are_read_dbt_models_apart_never_an_undo_or_down_file() {
        for (path, expected) in [
            ("db/migrations/20261104_drop_total.sql", true),
            ("schema/V12__orders.sql", true),
            ("db/migrate/20261104120000_remove_total.rb", true),
            ("app/migrations/0042_remove_total.py", true),
            ("alembic/versions/abc123_drop.py", true),
            (
                "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1808992200000-AddDataReconciliations.ts",
                true,
            ),
            ("src/services/orders.ts", false),
            ("schema/U12__orders.sql", false),
            ("migrations/000012_orders.down.sql", false),
            ("analytics/models/marts/orders.sql", false),
            ("flyway/U12__drop_orders.sql", false),
            ("flyway/u12__drop_orders.SQL", false),
            ("U1__orders.sql", false),
            ("flyway/V12__orders.sql", true),
            ("flyway/U12_drop_orders.sql", true),
            ("flyway/U__drop_orders.sql", true),
            ("migrations/U12__/drop_orders.sql", true),
            ("migrations/000012_orders.up.sql", true),
        ] {
            assert_eq!(is_migration_path(path), expected, "{path}");
        }
        for (path, expected) in [
            ("analytics/models/marts/orders.sql", true),
            ("analytics/macros/cents.sql", false),
            ("models/orders.sql", true),
            ("analytics/Models/marts/Orders.SQL", true),
            ("analytics/models/a/.sql", true),
            ("analytics/models/b/models/.sql", true),
            ("analytics/models/.sql", false),
            ("analytics/notmodels/orders.sql", false),
            ("analytics/models/orders.sql.bak", false),
            ("analytics/models/macros/cents.sql", false),
            ("x\n/models/orders.sql", true),
            ("x\nmodels/orders.sql", false),
            ("analytics/models/a\nb.sql", false),
        ] {
            assert_eq!(is_dbt_model_path(path), expected, "{path:?}");
        }
        assert_eq!(
            read_added_text(Some(
                "@@ -1,3 +1,3 @@\n ALTER TABLE a ADD b int;\n-ALTER TABLE a DROP c;\n+ALTER TABLE a DROP d;\n+++ not a line"
            )),
            "ALTER TABLE a DROP d;"
        );
    }

    #[test]
    fn postgresqls_columns_dropped_renamed_and_retyped_quoted_or_not() {
        assert_eq!(
            kinds(&read_sql_changes(
                r#"
          ALTER TABLE "public"."orders" DROP COLUMN "total", RENAME COLUMN status TO state;
          ALTER TABLE ONLY public.orders ALTER COLUMN amount TYPE numeric(12, 2);
          ALTER TABLE IF EXISTS customers RENAME TO clients;
        "#
            )),
            vec![
                "DropColumn public.orders total",
                "RenameColumn public.orders status state",
                "AlterColumn public.orders amount",
                "RenameTable customers clients",
            ]
        );
    }

    #[test]
    fn mysqls_modify_and_change_sql_servers_alter_column_and_drop_table() {
        assert_eq!(
            kinds(&read_sql_changes(
                r#"
          ALTER TABLE `shop`.`orders` MODIFY COLUMN note VARCHAR(500), CHANGE total amount DECIMAL(10,2);
          ALTER TABLE [dbo].[orders] ALTER COLUMN [status] NVARCHAR(20);
          DROP TABLE IF EXISTS legacy_orders, old_carts;
        "#
            )),
            vec![
                "AlterColumn shop.orders note",
                "RenameColumn shop.orders total amount",
                "AlterColumn dbo.orders status",
                "DropTable legacy_orders",
                "DropTable old_carts",
            ]
        );
    }

    #[test]
    fn a_constraint_an_index_or_a_default_is_no_column_and_comments_say_nothing() {
        assert!(read_sql_changes(
            r"
        -- ALTER TABLE orders DROP COLUMN total;
        /* DROP TABLE orders; */
        ALTER TABLE orders DROP CONSTRAINT orders_pkey, ALTER COLUMN total SET NOT NULL, ALTER COLUMN total DROP DEFAULT;
      "
        )
        .is_empty());
    }

    #[test]
    fn a_block_comment_ends_at_its_first_close_on_its_line_or_a_later_one() {
        assert_eq!(
            kinds(&read_sql_changes(
                &[
                    "/* ALTER TABLE orders DROP COLUMN amount; */ ALTER TABLE orders DROP COLUMN total; /**/",
                    "/* DROP TABLE carts;",
                    "   still the comment */ -- DROP TABLE baskets;",
                    "DROP TABLE legacy_orders; /*/ DROP TABLE notes; */",
                ]
                .join("\n")
            )),
            vec!["DropColumn orders total", "DropTable legacy_orders"]
        );
        assert_eq!(
            without_sql_comments("a/*b*/c--d\ne/**/f/*/g*/h/*i"),
            "a c \ne f h/*i"
        );
    }

    #[test]
    fn names_as_long_as_databases_make_them_in_each_kind_of_quotes() {
        let table = "o".repeat(63);
        let column = "t".repeat(128);
        let status = "s".repeat(128);
        let state = "u".repeat(64);
        assert_eq!(
            kinds(&read_sql_changes(&format!(
                "ALTER TABLE \"{table}\" DROP COLUMN \"{column}\", RENAME COLUMN [{status}] TO `{state}`;"
            ))),
            vec![
                format!("DropColumn {table} {column}"),
                format!("RenameColumn {table} {status} {state}"),
            ]
        );
    }

    #[test]
    fn a_typeorm_migrations_up_step_never_its_down_step() {
        assert_eq!(
            kinds(&read_data_changes(&[file(
                "Postgres/SchemaMigrations/1808992200000-DropTotal.ts",
                &[
                    "export class DropTotal implements MigrationInterface {",
                    "  public async up(queryRunner: QueryRunner): Promise<void> {",
                    "    await queryRunner.query(`ALTER TABLE \"orders\" DROP COLUMN \"total\"`);",
                    "  }",
                    "  public async down(queryRunner: QueryRunner): Promise<void> {",
                    "    await queryRunner.query(`ALTER TABLE \"orders\" DROP COLUMN \"amount\"`);",
                    "  }",
                    "}",
                ],
                "added",
            )])),
            vec!["DropColumn orders total"]
        );
    }

    #[test]
    fn rails_before_def_down_with_or_without_parentheses() {
        assert_eq!(
            kinds(&read_data_changes(&[file(
                "db/migrate/20261104120000_cleanup.rb",
                &[
                    "class Cleanup < ActiveRecord::Migration[7.1]",
                    "  def up",
                    "    remove_column :orders, :total, :integer",
                    "    remove_columns :orders, :coupon, :note, type: :string",
                    "    rename_column :orders, :status, :state",
                    "    drop_table :legacy_orders",
                    "  end",
                    "  def down",
                    "    remove_column :orders, :state",
                    "  end",
                    "end",
                ],
                "added",
            )])),
            vec![
                "DropColumn orders total",
                "DropColumn orders coupon",
                "DropColumn orders note",
                "RenameColumn orders status state",
                "DropTable legacy_orders",
            ]
        );
        assert_eq!(
            kinds(&read_data_changes(&[file(
                "db/migrate/20261104120000_calls.rb",
                &[
                    "class Calls < ActiveRecord::Migration[7.1]",
                    "  def change",
                    "    remove_column( :orders , :total )",
                    "    remove_column(\"orders\", \"coupon\", :string)",
                    "    remove_columns(:orders, :note, :memo)",
                    "    rename_column (\"orders\", \"status\", \"state\")",
                    "    rename_column(",
                    "      :carts,",
                    "      :owner,",
                    "      :customer",
                    "    )",
                    "    change_column(:orders, :amount, :decimal)",
                    "    drop_table(:legacy_orders)",
                    "    rename_table\t(:carts, :baskets)",
                    "  end",
                    "end",
                ],
                "added",
            )])),
            vec![
                "DropColumn orders total",
                "DropColumn orders coupon",
                "DropColumn orders note",
                "DropColumn orders memo",
                "RenameColumn orders status state",
                "RenameColumn carts owner customer",
                "AlterColumn orders amount",
                "DropTable legacy_orders",
                "RenameTable carts baskets",
            ]
        );
    }

    #[test]
    fn alembics_alter_column_with_parentheses_among_its_arguments_or_over_lines() {
        assert_eq!(
            kinds(&read_data_changes(&[file(
                "alembic/versions/abc124_amounts.py",
                &[
                    "def upgrade():",
                    "    op.alter_column('orders', 'amount', type_=sa.Numeric(12, 2))",
                    "    op.alter_column(",
                    "        \"orders\",",
                    "        \"status\",",
                    "        new_column_name=\"state\",",
                    "    )",
                    "    op.alter_column('orders', 'note', nullable=False)",
                ],
                "added",
            )])),
            vec![
                "AlterColumn orders amount",
                "RenameColumn orders status state"
            ]
        );
        // A call left open is no match: the next one is read from its own start.
        assert_eq!(
            alembic_alter_columns("op.alter_column('a', 'b', op.alter_column('c', 'd', x=1)"),
            vec![("c".to_string(), "d".to_string(), ", x=1".to_string())]
        );
    }

    #[test]
    fn alembics_upgrade_djangos_operations_sequelize_and_knex() {
        assert_eq!(
            kinds(&read_data_changes(&[
                file(
                    "alembic/versions/abc123_cleanup.py",
                    &[
                        "def upgrade():",
                        "    op.drop_column('orders', 'total')",
                        "    op.alter_column('orders', 'status', new_column_name='state')",
                        "def downgrade():",
                        "    op.drop_column('orders', 'state')",
                    ],
                    "added",
                ),
                file(
                    "shop/migrations/0042_cleanup.py",
                    &[
                        "operations = [",
                        "    migrations.RemoveField(model_name='order', name='coupon'),",
                        "]",
                    ],
                    "added",
                ),
            ])),
            vec![
                "DropColumn orders total",
                "RenameColumn orders status state",
                "DropColumn order coupon",
            ]
        );
        assert_eq!(
            kinds(&read_data_changes(&[file(
                "migrations/20261104-cleanup.js",
                &[
                    "module.exports = {",
                    "  up: async (queryInterface) => {",
                    "    await queryInterface.removeColumn('orders', 'total');",
                    "    await queryInterface.renameTable('carts', 'baskets');",
                    "  },",
                    "  down: async (queryInterface) => {",
                    "    await queryInterface.removeColumn('orders', 'amount');",
                    "  },",
                    "};",
                ],
                "added",
            )])),
            vec!["DropColumn orders total", "RenameTable carts baskets"]
        );
    }

    #[test]
    fn a_dbt_model_changed_a_removed_migration_or_code_changes_nothing() {
        let changes = read_data_changes(&[
            file(
                "analytics/models/marts/orders_daily.sql",
                &["select 1"],
                "modified",
            ),
            file("db/migrations/001.sql", &["DROP TABLE orders;"], "removed"),
            file(
                "src/orders.ts",
                &["// ALTER TABLE orders DROP COLUMN total"],
                "added",
            ),
        ]);
        assert_eq!(kinds(&changes), vec!["ChangeModel orders_daily"]);
        assert!(!changes[0].is_model_name);
        let django = read_data_changes(&[file(
            "shop/migrations/0042_cleanup.py",
            &["migrations.RemoveField(model_name='order', name='coupon'),"],
            "added",
        )]);
        assert!(django[0].is_model_name);
    }

    #[test]
    fn a_column_is_found_as_a_whole_word_in_any_case() {
        assert_eq!(column_pattern("total$"), "(?i)\\btotal\\$\\b");
        assert_eq!(
            split_qualified("db.\"my.schema\".orders"),
            vec!["db", "my.schema", "orders"]
        );
        assert_eq!(unquote(" [orders] "), "orders");
        assert_eq!(unquote("\""), "\"");
    }

    /// Each reader takes time in line with what the author wrote, on the shapes that made Node's
    /// first patterns slow (Rails' remove_column took 13.9 s on one 100,000-character line of
    /// tabs) - and a change after them is still read.
    fn long_text(length: usize, start: &str, unit: &str, end: &str) -> String {
        let count = length
            .saturating_sub(start.len() + end.len())
            .div_ceil(unit.len());
        format!("{start}{}{end}", unit.repeat(count))
    }

    const LENGTH: usize = 100_000;

    fn assert_files_in_line(name: &str, make: &dyn Fn(usize) -> Vec<CodeHostChangedFile>) {
        crate::production_review::assert_in_line_with_input(name, make, LENGTH, &|files| {
            read_data_changes(files);
        });
    }

    #[test]
    fn rails_calls_before_tabs_are_read_in_line_with_them() {
        for call in [
            "remove_column",
            "remove_columns",
            "rename_column",
            "change_column",
            "drop_table",
            "rename_table",
        ] {
            assert_files_in_line(call, &|length| {
                vec![file(
                    "db/migrate/20261104120000_tabs.rb",
                    &[&long_text(length, call, "\t", "-")],
                    "added",
                )]
            });
        }
    }

    #[test]
    fn alembics_alter_column_called_again_and_again_never_closed_is_read_in_line_with_it() {
        let unit = "op.alter_column('orders', 'total', ";
        assert_files_in_line("alter_column", &|length| {
            vec![file(
                "alembic/versions/abc125_open.py",
                &[&long_text(length, "", unit, "")],
                "added",
            )]
        });
        let open = long_text(LENGTH, "", unit, "");
        assert!(
            read_data_changes(&[file("alembic/versions/abc125_open.py", &[&open], "added")])
                .is_empty()
        );
        // Every call is open but the last, which a ")" closes.
        let closed = format!("{open}op.alter_column('orders', 'note', type_=Text)");
        assert_eq!(
            kinds(&read_data_changes(&[file(
                "alembic/versions/abc126.py",
                &[&closed],
                "added"
            )])),
            vec!["AlterColumn orders note"]
        );
    }

    #[test]
    fn sql_opened_and_never_closed_is_read_in_line_with_it_and_what_follows_still_counts() {
        for unit in ["ALTER TABLE [", "ALTER TABLE a.[", "DROP TABLE [", "/* "] {
            assert_files_in_line(unit, &|length| {
                vec![file(
                    "db/migrations/20261104_open.sql",
                    &[&long_text(length, "", unit, "")],
                    "added",
                )]
            });
        }
        // The next line the change adds is still read.
        let open = long_text(LENGTH, "", "ALTER TABLE [", "");
        assert_eq!(
            kinds(&read_data_changes(&[file(
                "db/migrations/20261105.sql",
                &[&open, "ALTER TABLE orders DROP COLUMN total;"],
                "added"
            )])),
            vec!["DropColumn orders total"]
        );
        for (name, unit, start, end) in [
            ("models folders", "/models/", "", "x"),
            ("underscores", "__", "U1", "x"),
        ] {
            assert_files_in_line(name, &|length| {
                vec![file(
                    &long_text(length, start, unit, end),
                    &["DROP TABLE orders;"],
                    "added",
                )]
            });
        }
    }

    #[test]
    fn rails_python_django_and_js_migration_patterns_detect_all_schema_changes() {
        let rails = file(
            "db/migrate/20261220_changes.rb",
            &[
                "remove_column :orders, :legacy_note",
                "remove_columns :orders, :total, :coupon, type: :string",
                "rename_column :orders, :amt, :amount",
                "change_column :orders, :status, :integer",
                "drop_table :temp_carts",
                "rename_table :old_logs, :audit_logs",
            ],
            "added",
        );
        let rails_kinds = kinds(&read_data_changes(&[rails]));
        assert!(rails_kinds.contains(&"DropColumn orders legacy_note".to_string()));
        assert!(rails_kinds.contains(&"DropColumn orders total".to_string()));
        assert!(rails_kinds.contains(&"DropColumn orders coupon".to_string()));
        assert!(rails_kinds.contains(&"RenameColumn orders amt amount".to_string()));
        assert!(rails_kinds.contains(&"AlterColumn orders status".to_string()));
        assert!(rails_kinds.contains(&"DropTable temp_carts".to_string()));
        assert!(rails_kinds.contains(&"RenameTable old_logs audit_logs".to_string()));

        let python = file(
            "alembic/versions/0001_changes.py",
            &[
                "op.drop_column('invoices', 'old_tax')",
                "op.drop_table('legacy_sessions')",
                "op.rename_table('bills', 'invoices_v2')",
                "migrations.RemoveField(model_name='Customer', name='fax')",
                "migrations.RenameField(model_name='Customer', old_name='zip', new_name='postal')",
                "migrations.DeleteModel(name='LegacyAudit')",
            ],
            "added",
        );
        let py_changes = read_data_changes(&[python]);
        assert!(py_changes
            .iter()
            .any(|c| c.is_model_name && c.table == "Customer"));
        assert!(py_changes
            .iter()
            .any(|c| c.is_model_name && c.table == "LegacyAudit"));
        let py_kinds = kinds(&py_changes);
        assert!(py_kinds.contains(&"DropColumn invoices old_tax".to_string()));
        assert!(py_kinds.contains(&"DropTable legacy_sessions".to_string()));
        assert!(py_kinds.contains(&"RenameTable bills invoices_v2".to_string()));

        let js = file(
            "migrations/20261220_update.ts",
            &[
                "await queryInterface.removeColumn('payments', 'cvv');",
                "await queryRunner.renameColumn('payments', 'ref', 'reference_id');",
                "await queryInterface.changeColumn('payments', 'amount', { type: 'BIGINT' });",
                "await knex.schema.dropTableIfExists('staging_imports');",
                "await queryInterface.renameTable('txns', 'transactions');",
            ],
            "added",
        );
        let js_kinds = kinds(&read_data_changes(&[js]));
        assert!(js_kinds.contains(&"DropColumn payments cvv".to_string()));
        assert!(js_kinds.contains(&"RenameColumn payments ref reference_id".to_string()));
        assert!(js_kinds.contains(&"AlterColumn payments amount".to_string()));
        assert!(js_kinds.contains(&"DropTable staging_imports".to_string()));
        assert!(js_kinds.contains(&"RenameTable txns transactions".to_string()));
    }
}
