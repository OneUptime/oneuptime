//! The keys senders present to OneUptime: a monitor's, a workflow's, a telemetry ingestion key, the
//! link of a form, and the name that a person chose for a monitor's email address. Nothing but the
//! key says whose a request, an email or a metric is, so what is sent with a key goes to whoever's
//! record holds it.
//!
//! So a key is one record's at a time, and one project's for good. When it is given up, by a reset
//! or with its record or its project, the senders that nobody told go on with it, and another
//! project that took it would read what they send. `ou_presented_keys` says which project each key
//! is of. It is asked, and written, in the transaction that gives a record the key ([`KeyClaim`]),
//! so of two writers at the same moment one gets it.
//!
//! Releases before this one let records share a key, and those keep it. What is sent with it goes to
//! the one that was made last, as in every release up to 18.7.6 ([`newest_holder_sql`]), and the
//! owners of their projects are told of them ([`shared_keys`]). A unique index on the lookup hashes,
//! which could not be built where there are such records, has to wait for a release after they are
//! gone.

use crate::hooks::create_limit::CreateLimit;
use crate::metadata::find_table;
use crate::props::{DbError, InteractionProps, TakenBy};
use crate::query::{extract_uuid, unwrap_typed_wire_scalar};
use crate::service::{PgRow, PgService, PostgresErrorTranslator};
use crate::unique_constraints::kind_in_sentence;
use async_trait::async_trait;
use ou_crypto::{hmac_sha256_hex, legacy_hash_bare, read_stored_value, ENCRYPTED_VALUE_PREFIX};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// How a key may be written and still be the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spelling {
    /// An ID, in capitals or not.
    Id,
    /// The name in an email address, in capitals or not.
    MailName,
    /// As it is: every letter counts.
    Exact,
}

/// A column whose keys senders present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentedKeyColumn {
    /// The table it is in.
    pub table: &'static str,
    /// The column that holds the key.
    pub column: &'static str,
    /// The column with the hash that the key's record is found by. `None` for the link of a form and
    /// the name in an address, which are found as they are.
    pub hash_column: Option<&'static str>,
    /// The type of the monitors that are found by the key. One of another type may hold it too, and
    /// gets nothing that is sent with it.
    pub monitor_type: Option<&'static str>,
    spelling: Spelling,
}

/// The types of the monitors that something is sent to.
const INCOMING_REQUEST: &str = "Incoming Request";
const SERVER: &str = "Server";
const INCOMING_EMAIL: &str = "Incoming Email";

/// Every column whose keys senders present with nothing beside them. The key of a probe, a runner
/// or a SCIM connection is presented with its record's ID, and opens no other record.
pub const PRESENTED_KEY_COLUMNS: [PresentedKeyColumn; 8] = [
    PresentedKeyColumn {
        monitor_type: Some(INCOMING_REQUEST),
        ..key_of(
            "Monitor",
            "incomingRequestSecretKey",
            Some("incomingRequestSecretKeyHash"),
        )
    },
    PresentedKeyColumn {
        monitor_type: Some(SERVER),
        ..key_of(
            "Monitor",
            "serverMonitorSecretKey",
            Some("serverMonitorSecretKeyHash"),
        )
    },
    PresentedKeyColumn {
        monitor_type: Some(INCOMING_EMAIL),
        ..key_of(
            "Monitor",
            "incomingEmailSecretKey",
            Some("incomingEmailSecretKeyHash"),
        )
    },
    PresentedKeyColumn {
        monitor_type: Some(INCOMING_EMAIL),
        spelling: Spelling::MailName,
        ..key_of("Monitor", "incomingEmailCustomLocalPart", None)
    },
    PresentedKeyColumn {
        spelling: Spelling::Exact,
        ..key_of("Workflow", "webhookSecretKey", Some("webhookSecretKeyHash"))
    },
    key_of(
        "Workflow",
        "incomingEmailSecretKey",
        Some("incomingEmailSecretKeyHash"),
    ),
    key_of("TelemetryIngestionKey", "secretKey", Some("secretKeyHash")),
    key_of("Form", "shareKey", None),
];

/// A key that is an ID.
const fn key_of(
    table: &'static str,
    column: &'static str,
    hash_column: Option<&'static str>,
) -> PresentedKeyColumn {
    PresentedKeyColumn {
        table,
        column,
        hash_column,
        monitor_type: None,
        spelling: Spelling::Id,
    }
}

/// `ENCRYPTION_SECRET`, and the secret it replaced while that one is set.
pub type Secrets<'a> = (&'a str, Option<&'a str>);

/// What `ou_presented_keys` keeps of a key of `column`, written as a presented one is compared with
/// it: an HMAC of the column's name, keyed by the key. `ENCRYPTION_SECRET` has no part in it: when
/// that is changed nobody has the keys that were given up, to hash them again, and they would be
/// anybody's from then on.
pub fn key_hash(table: &str, column: &str, key: &str) -> String {
    hmac_sha256_hex(key.as_bytes(), format!("{table}.{column}").as_bytes())
}

impl PresentedKeyColumn {
    /// What a person calls the key, and what they do to give one up.
    const fn words(&self) -> (&'static str, &'static str) {
        match self.spelling {
            Spelling::MailName => ("name", "Change"),
            Spelling::Id | Spelling::Exact => ("key", "Reset"),
        }
    }

    /// Why a record is not given a key that is another's, in the same words for every case: whose it
    /// is, or was, is not for the caller to know.
    fn refusal(&self) -> String {
        let (key, _) = self.words();
        format!("This {key} cannot be used: another record has it, or another project had it before. Choose another {key}, then try again.")
    }

    /// The same where `holder` has it, a record that the caller may read.
    fn refusal_naming(&self, holder: &str) -> String {
        let (key, give_up) = self.words();
        format!("This {key} cannot be used: {holder} has it. {give_up} it there or delete that one first, or choose another {key}, then try again.")
    }

    /// `key` as a presented one is compared with it.
    fn as_compared(&self, key: &str) -> String {
        if self.spelling == Spelling::Exact {
            return key.to_string();
        }
        let key = key.trim().to_ascii_lowercase();
        match (self.hash_column, self.spelling, Uuid::try_parse(&key)) {
            // The database keeps it as an ID, which it is in every spelling.
            (None, Spelling::Id, Ok(id)) => id.to_string(),
            _ => key,
        }
    }

    /// The key that is stored by writing `value` to the column. One with a lookup hash is encrypted
    /// by then (`protect_write_columns`).
    fn key_in(&self, value: &Value, (secret, previous): Secrets<'_>) -> Option<String> {
        match (self.hash_column, self.spelling) {
            (Some(_), _) => read_stored_value(value.as_str()?, secret, previous),
            (None, Spelling::Id) => stored_id(value).map(|id| id.to_string()),
            (None, _) => match unwrap_typed_wire_scalar(value).ok()? {
                Value::String(name) => Some(name),
                // Stored as it is written.
                name @ (Value::Number(_) | Value::Bool(_)) => Some(name.to_string()),
                _ => None,
            },
        }
    }

    /// What [`key_hash`] is of `key`.
    fn key_hash(&self, key: &str) -> String {
        key_hash(self.table, self.column, &self.as_compared(key))
    }

    /// What a record that has `key` may hold of it: the hash under either secret, or the key as it is,
    /// as it was kept before keys were encrypted.
    fn forms(&self, key: &str, (secret, previous): Secrets<'_>) -> Vec<String> {
        let key = self.as_compared(key);
        let secrets = match self.hash_column {
            Some(_) => vec![Some(secret), previous],
            None => Vec::new(),
        };
        let hashes = secrets.into_iter().flatten();
        let mut forms: Vec<String> = hashes
            .map(|secret| legacy_hash_bare(&key, secret))
            .collect();
        forms.push(key);
        forms
    }

    /// The condition that the row `held` of the table has the key whose [`Self::forms`] are `$1`.
    fn holds_sql(&self) -> String {
        let column = self.column;
        match (self.hash_column, self.spelling) {
            (Some(hash_column), _) => format!(
                r#"(held."{hash_column}" = ANY($1::text[])
                    OR (held."{column}" = ANY($1::text[])
                        AND held."{column}" NOT LIKE '{ENCRYPTED_VALUE_PREFIX}%'))"#
            ),
            (None, Spelling::MailName) => {
                format!(r#"lower(held."{column}") = ANY($1::text[])"#)
            }
            (None, _) => format!(r#"held."{column}" = ANY($1::text[]::uuid[])"#),
        }
    }

    /// Whether the row `held` of the table is archived.
    fn archived_sql(&self) -> &'static str {
        let column = find_table(self.table).and_then(|table| table.find_column("isArchived"));
        match column {
            Some(_) => r#"COALESCE(held."isArchived", false)"#,
            None => "false",
        }
    }

    /// The rows of the table that have a key, each with that one of its [`Self::forms`] in `$2` which
    /// it holds, and with whether a sender's key finds such a record.
    fn holders_sql(&self) -> String {
        let (table, key) = (self.table, format!(r#"held."{}""#, self.column));
        let of_its_type = self.monitor_type.map_or_else(String::new, |monitor_type| {
            format!(r#" AND held."monitorType" = '{monitor_type}'"#)
        });
        let archived = self.archived_sql();
        let rows = |form: &str, among: &str| {
            format!(
                r#"SELECT {form}::text AS "form", held."_id", held."projectId", held."name",
                          {archived} AS "is_archived", held."createdAt",
                          (held."deletedAt" IS NULL{of_its_type}) AS "is_found"
                   FROM "{table}" held WHERE {form} = {among}"#
            )
        };
        match (self.hash_column, self.spelling) {
            (Some(hash_column), _) => {
                let hashed = rows(&format!(r#"held."{hash_column}""#), "ANY($2::text[])");
                let as_written =
                    format!("ANY($2::text[]) AND {key} NOT LIKE '{ENCRYPTED_VALUE_PREFIX}%'");
                format!("{hashed} UNION ALL {}", rows(&key, &as_written))
            }
            (None, Spelling::MailName) => rows(&format!("lower({key})"), "ANY($2::text[])"),
            (None, _) => rows(&key, "ANY($2::text[]::uuid[])"),
        }
    }

    /// The [`Self::forms`] of all `keys`, each beside the hash of its key and what came with that.
    fn forms_of(
        &self,
        keys: &[(String, Uuid)],
        secrets: Secrets<'_>,
    ) -> (Vec<String>, Vec<String>, Vec<Uuid>) {
        let (mut key_hashes, mut forms, mut projects) = (Vec::new(), Vec::new(), Vec::new());
        for (key, project_id) in keys {
            for form in self.forms(key, secrets) {
                key_hashes.push(self.key_hash(key));
                forms.push(form);
                projects.push(*project_id);
            }
        }
        (key_hashes, forms, projects)
    }
}

/// The ID that is stored by writing `value` to an ID column: of a typed one its value, whatever else
/// it holds.
fn stored_id(value: &Value) -> Option<Uuid> {
    extract_uuid(&unwrap_typed_wire_scalar(value).ok()?).ok()
}

/// The end of a statement that finds whose a sender's key is, among the rows `held` of its table
/// that have the key. Another project's row than the one the key is of is not found, and of several
/// it is the one made last. `key_hash` names the parameter that is bound to [`key_hash`].
///
/// So where an older release let records share a key, its senders go on reaching the record that they
/// reached up to 18.7.6, and never another project's: not once that one has given the key up.
pub fn newest_holder_sql(held: &str, key_hash: &str) -> String {
    format!(
        r#"AND COALESCE(
                   (SELECT "project_id" FROM "ou_presented_keys" WHERE "key_hash" = {key_hash}),
                   {held}."projectId"
               ) = {held}."projectId"
           ORDER BY {held}."createdAt" DESC, {held}."_id"
           LIMIT 1"#
    )
}

/// Writes down whose `keys` of `column` are where that is not written down yet, which it is not for
/// one that was given before there was `ou_presented_keys`. Each comes with the project of a record
/// that has it, or had it until now: where several records share it, it is the key of the one that
/// gets what is sent with it, which is the one made last. Returns how many it wrote down.
///
/// # Errors
///
/// When the database cannot be read or written.
pub async fn write_down_holders(
    database: impl PgExecutor<'_>,
    column: &PresentedKeyColumn,
    keys: &[(String, Uuid)],
    secrets: Secrets<'_>,
) -> Result<u64, sqlx::Error> {
    let (key_hashes, forms, projects) = column.forms_of(keys, secrets);
    let sql = format!(
        r#"INSERT INTO "ou_presented_keys" ("key_hash", "project_id")
           SELECT DISTINCT ON (given."key_hash")
                  given."key_hash", COALESCE(held."projectId", given."project_id")
           FROM unnest($1::text[], $2::text[], $3::uuid[]) AS given ("key_hash", "form", "project_id")
           LEFT JOIN ({holders}) AS held ON held."form" = given."form"
           ORDER BY given."key_hash", held."_id" IS NULL, NOT held."is_found",
                    held."createdAt" DESC, held."_id"
           ON CONFLICT ("key_hash") DO NOTHING"#,
        holders = column.holders_sql(),
    );
    let written = sqlx::query(AssertSqlSafe(sql))
        .bind(key_hashes)
        .bind(forms)
        .bind(projects)
        .execute(database)
        .await?;
    Ok(written.rows_affected())
}

/// A key that more than one record has, or a record of another project than the key is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedKey {
    /// Where the records have it.
    pub column: &'static PresentedKeyColumn,
    /// What `ou_presented_keys` keeps of it ([`key_hash`]).
    pub key_hash: String,
    /// The records, from the one made last.
    pub records: Vec<SharingRecord>,
}

/// A record that has a [`SharedKey`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharingRecord {
    /// Its id.
    pub id: Uuid,
    /// The project it is in.
    pub project_id: Uuid,
    /// What a person called it.
    pub name: String,
    /// Whether it is archived.
    pub is_archived: bool,
    /// Whether what is sent with the key goes to it, as it does to one record at the most.
    pub gets_what_is_sent: bool,
}

/// The keys among `keys` of `column` that records share, as a release before this one let them.
/// Whose each is has been written down by then ([`write_down_holders`]).
///
/// # Errors
///
/// When the database cannot be read.
pub async fn shared_keys(
    database: impl PgExecutor<'_>,
    column: &'static PresentedKeyColumn,
    keys: &[(String, Uuid)],
    secrets: Secrets<'_>,
) -> Result<Vec<SharedKey>, sqlx::Error> {
    let (key_hashes, forms, _) = column.forms_of(keys, secrets);
    let sql = format!(
        r#"SELECT held."key_hash", held."_id", held."projectId", held."name",
                  held."is_archived", held."is_its_projects"
           FROM (
               SELECT *, count(*) OVER (PARTITION BY "key_hash") AS "records"
               FROM (
                   SELECT DISTINCT given."key_hash", held."_id", held."projectId", held."name",
                          held."is_archived", held."createdAt",
                          held."projectId" = written."project_id" AS "is_its_projects"
                   FROM unnest($1::text[], $2::text[]) AS given ("key_hash", "form")
                   JOIN ({holders}) AS held ON held."form" = given."form" AND held."is_found"
                   JOIN "ou_presented_keys" written ON written."key_hash" = given."key_hash"
               ) AS held
           ) AS held
           WHERE held."records" > 1 OR NOT held."is_its_projects"
           ORDER BY held."key_hash", held."createdAt" DESC, held."_id""#,
        holders = column.holders_sql(),
    );
    let rows: Vec<(String, Uuid, Uuid, String, bool, bool)> = sqlx::query_as(AssertSqlSafe(sql))
        .bind(key_hashes)
        .bind(forms)
        .fetch_all(database)
        .await?;
    let mut shared: Vec<SharedKey> = Vec::new();
    for (key_hash, id, project_id, name, is_archived, is_its_projects) in rows {
        if shared.last().is_none_or(|last| last.key_hash != key_hash) {
            shared.push(SharedKey {
                column,
                key_hash,
                records: Vec::new(),
            });
        }
        let Some(SharedKey { records, .. }) = shared.last_mut() else {
            continue;
        };
        // As `newest_holder_sql` finds it.
        let is_found_before = records.iter().any(|record| record.gets_what_is_sent);
        records.push(SharingRecord {
            id,
            project_id,
            name,
            is_archived,
            gets_what_is_sent: is_its_projects && !is_found_before,
        });
    }
    Ok(shared)
}

/// The record that a write gives a key.
#[derive(Debug, Clone, Copy)]
enum GivenTo {
    /// A new one, of this project.
    NewRecordOf(Uuid),
    /// The one with this id.
    Record(Uuid),
}

/// What a [`KeyClaim`] is answered with.
enum Answer {
    /// The record has the key, which is written down as its project's.
    Given,
    /// It is not to have it. Where another record of its project has the key, it is that one.
    Taken(Option<TakenBy>),
}

/// A key that a write gives a record, asked for in the transaction that writes the record.
struct KeyClaim {
    column: &'static PresentedKeyColumn,
    key_hash: String,
    /// What a record that has the key may hold of it.
    forms: Vec<String>,
    given_to: GivenTo,
    secret: String,
    previous_secret: Option<String>,
    lock_key: String,
}

/// Neither the secrets nor what is made of the key are printed.
impl fmt::Debug for KeyClaim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyClaim")
            .field("table", &self.column.table)
            .field("column", &self.column.column)
            .field("given_to", &self.given_to)
            .finish_non_exhaustive()
    }
}

impl KeyClaim {
    /// The project of the record `id`, the key it holds as it is stored, and whether that is this
    /// one already. Nothing where there is no such record.
    async fn record(
        &self,
        connection: &mut PgConnection,
        id: Uuid,
    ) -> Result<Option<(Uuid, Option<String>, bool)>, sqlx::Error> {
        let sql = format!(
            r#"SELECT held."projectId", held."{column}"::text, COALESCE({holds}, false)
               FROM "{table}" held WHERE held."_id" = $2"#,
            column = self.column.column,
            holds = self.column.holds_sql(),
            table = self.column.table,
        );
        sqlx::query_as(AssertSqlSafe(sql))
            .bind(&self.forms)
            .bind(id)
            .fetch_optional(connection)
            .await
    }

    /// The record that the key is taken by, when it is one of `project_id` that is to be given it:
    /// another of that project, or any of another where the key is not written down as that
    /// project's. Where it is, the other project's record shares it since an older release, and is
    /// not found by it ([`newest_holder_sql`]). Of another project it is also one that was deleted.
    ///
    /// With it comes whether the key can be had once that record gives it up, as it is the
    /// project's.
    async fn holder(
        &self,
        connection: &mut PgConnection,
        project_id: Uuid,
    ) -> Result<Option<(TakenBy, bool)>, sqlx::Error> {
        let sql = format!(
            r#"SELECT held."_id", {archived} AS "is_archived",
                      held."projectId" = $2 AND COALESCE(written."project_id", $2) = $2
               FROM "{table}" held
               LEFT JOIN "ou_presented_keys" written ON written."key_hash" = $3
               WHERE {holds} AND CASE
                   WHEN held."projectId" = $2 THEN held."deletedAt" IS NULL
                   ELSE written."project_id" IS DISTINCT FROM $2
               END
               ORDER BY held."projectId" = $2, "is_archived", held."createdAt" DESC, held."_id"
               LIMIT 1"#,
            archived = self.column.archived_sql(),
            table = self.column.table,
            holds = self.column.holds_sql(),
        );
        let holder: Option<(Uuid, bool, bool)> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(&self.forms)
            .bind(project_id)
            .bind(&self.key_hash)
            .fetch_optional(connection)
            .await?;
        Ok(holder.map(|(id, is_archived, is_its_projects)| {
            let id = Some(id.to_string());
            (TakenBy { is_archived, id }, is_its_projects)
        }))
    }

    /// Writes down that the key is `project_id`'s, unless it is another's. Whether it is this one's.
    async fn is_of(
        &self,
        connection: &mut PgConnection,
        project_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let written_down: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ou_presented_keys" ("key_hash", "project_id") VALUES ($1, $2)
               ON CONFLICT ("key_hash") DO UPDATE SET "key_hash" = EXCLUDED."key_hash"
               RETURNING "project_id""#,
        )
        .bind(&self.key_hash)
        .bind(project_id)
        .fetch_one(connection)
        .await?;
        Ok(written_down == project_id)
    }

    /// Whether the record may have the key, which is then written down as its project's.
    async fn decide(&self, connection: &mut PgConnection) -> Result<Answer, sqlx::Error> {
        let (project_id, given_up) = match self.given_to {
            GivenTo::NewRecordOf(project_id) => (project_id, None),
            GivenTo::Record(id) => match self.record(connection, id).await? {
                // Nothing is written; or its own key is, again.
                None | Some((_, _, true)) => return Ok(Answer::Given),
                Some((project_id, given_up, false)) => (project_id, given_up),
            },
        };
        if let Some((holder, is_its_projects)) = self.holder(connection, project_id).await? {
            return Ok(Answer::Taken(is_its_projects.then_some(holder)));
        }
        if !self.is_of(connection, project_id).await? {
            return Ok(Answer::Taken(None));
        }
        // The key it gives up for this one may be older than `ou_presented_keys`.
        let secrets = (self.secret.as_str(), self.previous_secret.as_deref());
        let given_up = given_up.and_then(|stored| read_stored_value(&stored, secrets.0, secrets.1));
        if let Some(given_up) = given_up.filter(|key| !key.is_empty()) {
            let keys = [(given_up, project_id)];
            write_down_holders(connection, self.column, &keys, secrets).await?;
        }
        Ok(Answer::Given)
    }
}

#[async_trait]
impl CreateLimit for KeyClaim {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let taken_by = match self.decide(connection).await {
            Ok(Answer::Given) => return Ok(()),
            Ok(Answer::Taken(taken_by)) => taken_by,
            Err(error) => {
                let table = Some(self.column.table);
                return Err(PostgresErrorTranslator::translate_sqlx(&error, table));
            }
        };
        Err(DbError::ValueTaken {
            message: self.column.refusal(),
            key_columns: vec![self.column.column.to_string()],
            constraint: None,
            field: Some(self.column.column.to_string()),
            taken_by: taken_by.map(Box::new),
        })
    }
}

fn as_limits(claims: Vec<KeyClaim>) -> Vec<Arc<dyn CreateLimit>> {
    let limits = claims.into_iter();
    limits
        .map(|claim| Arc::new(claim) as Arc<dyn CreateLimit>)
        .collect()
}

impl PgService {
    /// What a create of `row` in `table` is decided by: that nobody else has, or had, the keys in
    /// it. The row is as it is stored (`protect_write_columns`).
    pub(crate) fn claims_of_new_record(
        &self,
        table: &PgTableDescriptor,
        row: &PgRow,
    ) -> Vec<Arc<dyn CreateLimit>> {
        match row.get("projectId").and_then(stored_id) {
            Some(project_id) => {
                as_limits(self.claims_of_keys(table, row, GivenTo::NewRecordOf(project_id)))
            }
            None => Vec::new(),
        }
    }

    /// The same of an update that writes `row` to the records `ids`: to one of them, if there are
    /// keys in it.
    pub(crate) fn claims_of_update(
        &self,
        table: &PgTableDescriptor,
        row: &PgRow,
        ids: &[Uuid],
    ) -> Result<Vec<Arc<dyn CreateLimit>>, DbError> {
        let Some(id) = ids.first() else {
            return Ok(Vec::new());
        };
        let claims = self.claims_of_keys(table, row, GivenTo::Record(*id));
        if let (Some(claim), true) = (claims.first(), ids.len() > 1) {
            let (key, _) = claim.column.words();
            return Err(DbError::BadData(format!(
                "One {key} cannot be given to several records. Change one at a time."
            )));
        }
        Ok(as_limits(claims))
    }

    /// `refusal` of a write to `table`. Where that is of a key which a record of the same project has,
    /// it names the record to a caller who may read it, and to any other says what it says of another
    /// project's. What they may read is asked once the write is undone: a [`KeyClaim`] cannot.
    pub(crate) async fn word_taken_key(
        &self,
        table: &'static PgTableDescriptor,
        mut refusal: DbError,
        props: &InteractionProps,
    ) -> DbError {
        let DbError::ValueTaken {
            message,
            field,
            taken_by,
            ..
        } = &mut refusal
        else {
            return refusal;
        };
        let column = PRESENTED_KEY_COLUMNS.iter().find(|column| {
            column.table == table.table_name && field.as_deref() == Some(column.column)
        });
        let (Some(column), Some(holder)) = (column, taken_by.as_deref()) else {
            return refusal;
        };
        match self.name_of_holder(table, holder, props).await {
            Some(name) => {
                let archived = if holder.is_archived { "archived " } else { "" };
                let kind = kind_in_sentence(table.singular_name);
                *message = column.refusal_naming(&format!(r#"the {archived}{kind} "{name}""#));
            }
            None => *taken_by = None,
        }
        refusal
    }

    /// What `holder` is called, if `props` may read it.
    async fn name_of_holder(
        &self,
        table: &'static PgTableDescriptor,
        holder: &TakenBy,
        props: &InteractionProps,
    ) -> Option<String> {
        let id = Uuid::try_parse(holder.id.as_deref()?).ok()?;
        let select = Map::from_iter([("name".to_string(), Value::Bool(true))]);
        let found = self.find_one_by_id(table, id, Some(&select), props);
        let name = found.await.ok()??.remove("name")?;
        name.as_str().map(ToString::to_string)
    }

    fn claims_of_keys(
        &self,
        table: &PgTableDescriptor,
        row: &PgRow,
        given_to: GivenTo,
    ) -> Vec<KeyClaim> {
        let secrets = self.encryption_secrets();
        let mut claims = Vec::new();
        for column in &PRESENTED_KEY_COLUMNS {
            if column.table != table.table_name {
                continue;
            }
            let key = row
                .get(column.column)
                .and_then(|value| column.key_in(value, secrets))
                .filter(|key| !column.as_compared(key).is_empty());
            let Some(key) = key else {
                continue;
            };
            let key_hash = column.key_hash(&key);
            claims.push(KeyClaim {
                column,
                lock_key: format!("presented-key:{key_hash}"),
                key_hash,
                forms: column.forms(&key, secrets),
                given_to,
                secret: secrets.0.to_string(),
                previous_secret: secrets.1.map(ToString::to_string),
            });
        }
        claims
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use serde_json::json;
    use std::collections::BTreeSet;

    const KEY: &str = "7b1d4c1e-5a0f-4b57-9d8e-2f6a1c3b4d5e";

    /// Every key that is found by a hash under `ENCRYPTION_SECRET` is listed, with its hash.
    #[test]
    fn every_key_with_a_lookup_hash_is_listed() {
        let of_the_schema: BTreeSet<(&str, &str, String)> = ou_schema_ir::pg_tables()
            .iter()
            .flat_map(|table| table.columns().iter().map(move |column| (table, column)))
            .filter(|(_, column)| column.column_type == Some("Hashed String"))
            .filter_map(|(table, hash)| {
                let key = hash.name.strip_suffix("Hash")?;
                let key = table.find_column(key)?;
                Some((table.table_name, key.name, hash.name.to_string()))
            })
            .collect();
        let listed: BTreeSet<_> = PRESENTED_KEY_COLUMNS
            .iter()
            .filter_map(|key| Some((key.table, key.column, key.hash_column?.to_string())))
            .collect();
        assert_eq!(listed, of_the_schema);
        for key in &PRESENTED_KEY_COLUMNS {
            let column = find_table(key.table).and_then(|table| table.find_column(key.column));
            let is_id = column.and_then(|column| column.column_type) == Some("Object ID");
            assert_eq!(key.spelling == Spelling::Id, is_id, "{key:?}");
        }
    }

    /// One key has one hash, however it is written, and another in each column.
    #[test]
    fn a_key_hash_is_of_the_key_and_its_column() {
        let hashes: BTreeSet<String> = PRESENTED_KEY_COLUMNS
            .iter()
            .map(|column| column.key_hash(KEY))
            .collect();
        assert_eq!(hashes.len(), PRESENTED_KEY_COLUMNS.len());
        assert!(hashes.iter().all(|hash| hash.len() == 64));
        for column in &PRESENTED_KEY_COLUMNS {
            let hash = column.key_hash(KEY);
            let is_same = |key: &str| column.key_hash(key) == hash;
            // As a lookup by it takes the key.
            let is_exact = column.spelling == Spelling::Exact;
            assert_eq!(is_same(&format!(" {} ", KEY.to_uppercase())), !is_exact);
            assert_eq!(is_same(&KEY.replace('-', "")), column.column == "shareKey");
            assert!(!is_same("a key of their own"));
        }
    }

    #[test]
    fn a_claim_prints_neither_the_key_nor_a_secret() -> Result<(), Box<dyn std::error::Error>> {
        let config = PgServiceConfig {
            encryption_secret: "the-secret".to_string(),
            previous_encryption_secret: Some("the-one-before".to_string()),
            ..PgServiceConfig::default()
        };
        let service = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
        let workflow = find_table("Workflow").ok_or("no Workflow")?;
        let row = PgRow::from_iter([
            ("projectId".to_string(), json!(Uuid::new_v4())),
            ("webhookSecretKey".to_string(), json!("my-webhook")),
            ("incomingEmailSecretKey".to_string(), Value::Null),
        ]);
        let claims = service.claims_of_new_record(workflow, &row);
        assert_eq!(claims.len(), 1);
        let printed = format!("{claims:?}");
        assert!(printed.contains("webhookSecretKey"), "{printed}");
        let hash = key_hash("Workflow", "webhookSecretKey", "my-webhook");
        for secret in ["my-webhook", "the-secret", "the-one-before", &hash] {
            assert!(!printed.contains(secret), "{printed}");
        }
        Ok(())
    }
}
