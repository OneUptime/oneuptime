//! A column that the schema marks as encrypted holds no value as it came (#18672). `PgService`
//! encrypts what is written through it. A statement of its own that writes such a column stands in
//! a function that encrypts, or is listed here with why it need not.

use std::collections::BTreeSet;
use std::error::Error;

use ou_schema_ir::{find_pg_table, PgTableDescriptor};

use super::sources::{compare, items_of, sources};

/// The functions and constants that hold such a statement and encrypt nothing: the file, the name,
/// and why that is right.
const LISTED: [(&str, &str, &str); 9] = [
    (
        "../ee/Rust/ou-ee/src/restore_runner.rs",
        "write_backup_setting",
        "puts back what it read of the row, which is encrypted in there",
    ),
    (
        "crates/ou-ai/src/auto_remediation/command_tools/test_round.rs",
        "runner",
        "is built for tests alone",
    ),
    (
        "crates/ou-auth/src/pg_store/second_steps.rs",
        "pg_confirm_totp_authenticator",
        "clears twoFactorOtpUrl to an empty string once the app is confirmed, which is no secret",
    ),
    (
        "crates/ou-domain-core/src/pg_store/users/account_changes.rs",
        "write",
        "clears twoFactorOtpUrl to an empty string on TOTP confirmation, which is no secret",
    ),
    (
        "crates/ou-domain-incidents/src/pg/oncall/readiness_ladder.rs",
        "upsert_readiness_method",
        "writes a placeholder, which is no secret",
    ),
    (
        "crates/ou-domain-platform/src/connect_callback.rs",
        "save_person_link",
        "each caller hands it a token that it encrypted, or none",
    ),
    (
        "crates/ou-frontend-host/src/acme/storage_and_certs.rs",
        "CREATE_ACCOUNT_KEY_SQL",
        "the function that runs it encrypts the key",
    ),
    (
        "crates/ou-notifications/src/saved_telephony.rs",
        "save_server_telephony",
        "is built for tests alone",
    ),
    (
        "crates/ou-setup/src/migrations_pre17/postgres_keys_and_links.rs",
        "move_legacy_snmp_v3_auth_to_columns",
        "moves what an older release stored, which CredentialsAtRest:EncryptInPlace encrypts later",
    ),
];

/// The entries of the list that `sql` begins with: it ends with its closing parenthesis, or where
/// the next part of the statement begins.
fn entries(sql: &str) -> Vec<&str> {
    let (mut entries, mut start, mut end) = (Vec::new(), 0, sql.len());
    let (mut depth, mut quote): (usize, Option<char>) = (0, None);
    for (at, c) in sql.char_indices() {
        let is_word = |word: &&str| sql[at..].starts_with(*word);
        match c {
            _ if quote.is_some() => quote = quote.filter(|open| *open != c),
            '\'' | '"' => quote = Some(c),
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            ',' if depth == 0 => {
                entries.push(&sql[start..at]);
                start = at + 1;
            }
            _ if depth > 0 => {}
            _ if [")", ";", "WHERE ", "FROM ", "RETURNING "]
                .iter()
                .any(is_word) =>
            {
                end = at;
                break;
            }
            _ => {}
        }
    }
    entries.push(&sql[start..end]);
    entries
}

/// The columns that the `SET` before `sql` gives a value: not those that it empties.
fn columns_set(sql: &str) -> Vec<&str> {
    entries(sql)
        .into_iter()
        .filter_map(|entry| entry.split_once('='))
        .filter(|(_, value)| value.trim() != "NULL")
        .flat_map(|(columns, _)| columns.trim().trim_matches(['(', ')']).split(','))
        .collect()
}

/// The table that `sql` begins with, and what follows its name.
fn table_named(sql: &str) -> Option<(&'static PgTableDescriptor, &str)> {
    let (name, rest) = sql.strip_prefix('"')?.split_once('"')?;
    Some((find_pg_table(name)?, rest))
}

/// The encrypted columns that the statements in `code` write a value to.
fn encrypted_columns_written(code: &str) -> BTreeSet<String> {
    let mut written = BTreeSet::new();
    let mut add = |table: &PgTableDescriptor, columns: Vec<&str>| {
        for column in columns {
            let column = column.trim().trim_matches('"');
            if table.find_column(column).is_some_and(|c| c.encrypted) {
                written.insert(format!("{}.{column}", table.table_name));
            }
        }
    };
    for insert in code.split("INSERT INTO ").skip(1) {
        let Some((table, rest)) = table_named(insert) else {
            continue;
        };
        if let Some(columns) = rest.trim_start().strip_prefix('(') {
            add(table, entries(columns));
        }
        if let Some((_, set)) = rest.split_once("DO UPDATE SET ") {
            add(table, columns_set(set));
        }
    }
    for update in code.split("UPDATE ").skip(1) {
        let Some((table, rest)) = table_named(update) else {
            continue;
        };
        if let Some((_, set)) = rest.split_once("SET ") {
            add(table, columns_set(set));
        }
    }
    written
}

/// The functions and constants of a source file that write an encrypted column and say nothing of
/// encrypting, with the columns.
fn written_as_it_came(source: &str) -> Vec<(&str, BTreeSet<String>)> {
    items_of(source)
        .into_iter()
        .filter(|(_, code)| !code.contains("encrypt"))
        .map(|(name, code)| (name, encrypted_columns_written(&code)))
        .filter(|(_, columns)| !columns.is_empty())
        .collect()
}

#[test]
fn no_statement_writes_an_encrypted_column_as_it_came_unlisted() -> Result<(), Box<dyn Error>> {
    let mut found = Vec::new();
    for (place, source) in sources()? {
        for (name, columns) in written_as_it_came(&source) {
            found.push((place.clone(), name.to_string(), columns));
        }
    }
    let (unlisted, for_nothing) = compare(&found, &LISTED);
    assert!(
        unlisted.is_empty(),
        "encrypted columns written past PgService: {unlisted:#?}. Write them through it, or \
         encrypt the value (ou_crypto::encrypt), or list the function above with why it need not."
    );
    assert!(
        for_nothing.is_empty(),
        "listed for nothing: {for_nothing:#?}"
    );
    Ok(())
}

#[test]
fn a_statement_that_writes_an_encrypted_column_as_it_came_is_found() {
    let source = r##"
        const RUN: &str = r#"INSERT INTO "WorkflowLog" ("_id", "logs", "triggerValues")
                             VALUES ($1, $2, $3)"#;
        // UPDATE "WorkflowLog" SET "triggerValues" = $1
        fn in_words() {}
        pub(crate) async fn kept_again(pool: &PgPool) {
            query("INSERT INTO \"ProjectSMTPConfig\" (\"_id\") VALUES ($1) \
                   ON CONFLICT (\"_id\") DO UPDATE SET \"password\" = EXCLUDED.\"password\"")
        }
        async fn many() {
            query(r#"UPDATE "GlobalConfig" config SET ("smtpHost", "smtpPassword") = ($1, f($2, $3)),
                         "twilioAuthToken" = $4, "smsProviderSecrets" = NULL
                     WHERE "callProviderSecrets" = $5"#)
        }
        fn as_the_service_does() {
            query(r#"UPDATE "WorkflowLog" SET "triggerValues" = $1"#).bind(encrypt(values, key))
        }
        fn another_column() {
            query(r#"UPDATE "WorkflowLog" SET "logs" = "triggerValues" WHERE "_id" = $1"#)
        }
    "##;
    let found: Vec<(&str, Vec<String>)> = written_as_it_came(source)
        .into_iter()
        .map(|(name, columns)| (name, columns.into_iter().collect()))
        .collect();
    let columns =
        |names: &[&str]| -> Vec<String> { names.iter().map(ToString::to_string).collect() };
    assert_eq!(
        found,
        [
            ("RUN", columns(&["WorkflowLog.triggerValues"])),
            ("kept_again", columns(&["ProjectSMTPConfig.password"])),
            (
                "many",
                columns(&["GlobalConfig.smtpPassword", "GlobalConfig.twilioAuthToken"])
            ),
        ]
    );
}
