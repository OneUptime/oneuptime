//! The PostgreSQL schema that the Node release's migrate job leaves in an
//! empty database, plus the rows it seeds there. This release applies them
//! to a new database itself, and checks that a database the Node release
//! migrated holds them.
//!
//! `Scripts/RustCodegen/GenerateDatabaseBaseline.js` writes `baseline/`
//! from a real run of the Node migrate job (`npm run generate-rust-baseline`;
//! Docs/migrations/README.md says when). The files hold:
//! - `schema.sql`: the schema, as `pg_dump --schema-only` prints it.
//! - `typeorm_migrations.tsv`: the rows of `migrations`, which names each
//!   TypeORM migration applied, in order.
//! - `data_migrations.txt`: the data migrations recorded in `DataMigrations`.
//! - `global_config.json`: the one `GlobalConfig` row, without its
//!   `instanceId` and timestamps, which differ between installations.
//!
//! A schema of a thousand tables does not fit in one transaction on a
//! Postgres with the default lock table (`max_locks_per_transaction` 64), so
//! it is applied a few dozen statements per transaction. Each transaction
//! also records how far it got in `ou_baseline_progress`, and a run that
//! stops part way (a crash, a lost connection) is taken up where it stopped
//! by the next one. The last transaction seeds the rows and drops
//! `ou_baseline_progress`: from then on the database is the one the Node
//! release would have made.

use crate::sql_script::split_statements;
use crate::PgError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Connection, Executor, PgConnection, Row};
use std::collections::BTreeSet;
use std::sync::OnceLock;

const SCHEMA_SQL: &str = include_str!("../baseline/schema.sql");
const TYPEORM_MIGRATIONS_TSV: &str = include_str!("../baseline/typeorm_migrations.tsv");
const DATA_MIGRATIONS_TXT: &str = include_str!("../baseline/data_migrations.txt");
const GLOBAL_CONFIG_JSON: &str = include_str!("../baseline/global_config.json");

/// Data migrations of the Node release that this release does not run yet:
/// none. `Scripts/RustCodegen/GenerateDatabaseBaseline.js` leaves the same
/// ones (`PENDING_IN_RUST`) out of `data_migrations.txt`.
pub const DATA_MIGRATIONS_NOT_YET_PORTED: &[&str] = &[];

/// Data migrations of the Node release that `oneuptime migrate` runs itself
/// on a database that lacks them, so they are not required of one.
/// `UpdateGlobalConfigFromEnv` copies the server's configuration (SMTP,
/// Twilio, SendGrid) into `GlobalConfig`: a new database gets it with the
/// baseline (`Baseline::with_global_config_values`), and a database an
/// earlier `oneuptime migrate` made, which left it pending, gets it from the
/// migrate job's data migration step, as the Node release would give it.
pub const DATA_MIGRATIONS_RUN_BY_THIS_RELEASE: &[&str] = &["UpdateGlobalConfigFromEnv"];

/// Records how far an interrupted application got; dropped once it is done.
pub const PROGRESS_TABLE: &str = "ou_baseline_progress";

/// Statements applied per transaction: few enough locks for a Postgres with
/// the default lock table, shared by many sessions.
pub const DEFAULT_CHUNK_STATEMENTS: usize = 64;

/// Settings `pg_dump` starts its scripts with, for one transaction.
const TRANSACTION_SETTINGS: &str = "SET LOCAL statement_timeout = 0; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL idle_in_transaction_session_timeout = 0; \
     SET LOCAL standard_conforming_strings = on; \
     SELECT pg_catalog.set_config('search_path', '', true); \
     SET LOCAL check_function_bodies = false; \
     SET LOCAL xmloption = content; \
     SET LOCAL client_min_messages = warning; \
     SET LOCAL row_security = off; \
     SET LOCAL default_tablespace = ''; \
     SET LOCAL default_table_access_method = heap";

/// A row of `migrations`: one TypeORM migration the Node release applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeOrmMigration {
    /// `migrations.timestamp`.
    pub timestamp: i64,
    /// `migrations.name`.
    pub name: String,
}

/// The Node release's schema and seeded rows, read from `baseline/`.
#[derive(Debug, Clone)]
pub struct Baseline {
    statements: Vec<String>,
    typeorm_migrations: Vec<TypeOrmMigration>,
    data_migrations: Vec<String>,
    global_config: serde_json::Value,
    fingerprint: String,
}

impl Baseline {
    /// The baseline built into this release.
    pub fn embedded() -> Result<&'static Baseline, PgError> {
        static EMBEDDED: OnceLock<Result<Baseline, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                Baseline::read(
                    SCHEMA_SQL,
                    TYPEORM_MIGRATIONS_TSV,
                    DATA_MIGRATIONS_TXT,
                    GLOBAL_CONFIG_JSON,
                )
            })
            .as_ref()
            .map_err(String::clone)
            .map_err(PgError::InvalidBaseline)
    }

    /// Reads a baseline from the contents of its four files.
    pub fn parse(
        schema_sql: &str,
        typeorm_migrations_tsv: &str,
        data_migrations_txt: &str,
        global_config_json: &str,
    ) -> Result<Self, PgError> {
        Self::read(
            schema_sql,
            typeorm_migrations_tsv,
            data_migrations_txt,
            global_config_json,
        )
        .map_err(PgError::InvalidBaseline)
    }

    /// `parse`, saying what is wrong with a broken baseline.
    fn read(
        schema_sql: &str,
        typeorm_migrations_tsv: &str,
        data_migrations_txt: &str,
        global_config_json: &str,
    ) -> Result<Self, String> {
        let invalid = |reason: String| reason;

        let statements = split_statements(schema_sql);
        if statements.is_empty() {
            return Err(invalid("schema.sql has no statements".to_string()));
        }
        if let Some(meta) = statements.iter().find(|s| s.starts_with('\\')) {
            return Err(invalid(format!(
                "schema.sql holds a psql command, which only psql runs: {}",
                preview(meta)
            )));
        }

        let mut typeorm_migrations = Vec::new();
        let mut typeorm_names = BTreeSet::new();
        for (number, line) in typeorm_migrations_tsv.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let row = line
                .split_once('\t')
                .and_then(|(timestamp, name)| {
                    Some(TypeOrmMigration {
                        timestamp: timestamp.trim().parse().ok()?,
                        name: Some(name.trim()).filter(|n| !n.is_empty())?.to_string(),
                    })
                })
                .ok_or_else(|| {
                    invalid(format!(
                        "typeorm_migrations.tsv line {} is not `timestamp<TAB>name`",
                        number + 1
                    ))
                })?;
            if !typeorm_names.insert(row.name.clone()) {
                return Err(invalid(format!(
                    "typeorm_migrations.tsv names {} twice",
                    row.name
                )));
            }
            typeorm_migrations.push(row);
        }
        if typeorm_migrations.is_empty() {
            return Err(invalid(
                "typeorm_migrations.tsv names no migration".to_string(),
            ));
        }

        let mut data_migrations = Vec::new();
        let mut data_names = BTreeSet::new();
        for name in data_migrations_txt.lines().map(str::trim) {
            if name.is_empty() {
                continue;
            }
            if !data_names.insert(name) {
                return Err(invalid(format!("data_migrations.txt names {name} twice")));
            }
            data_migrations.push(name.to_string());
        }

        let global_config: serde_json::Value = serde_json::from_str(global_config_json)
            .map_err(|err| invalid(format!("global_config.json: {err}")))?;
        if global_config
            .get("_id")
            .and_then(|id| id.as_str())
            .is_none()
        {
            return Err(invalid(
                "global_config.json is not a GlobalConfig row with an _id".to_string(),
            ));
        }

        let mut hasher = Sha256::new();
        for part in [
            schema_sql,
            typeorm_migrations_tsv,
            data_migrations_txt,
            global_config_json,
        ] {
            hasher.update(part.len().to_le_bytes());
            hasher.update(part.as_bytes());
        }

        Ok(Self {
            statements,
            typeorm_migrations,
            data_migrations,
            global_config,
            fingerprint: hex::encode(hasher.finalize()),
        })
    }

    /// The schema's statements, in the order they are applied.
    pub fn statements(&self) -> &[String] {
        &self.statements
    }

    /// The rows of `migrations`, in order.
    pub fn typeorm_migrations(&self) -> &[TypeOrmMigration] {
        &self.typeorm_migrations
    }

    /// The data migrations recorded as executed.
    pub fn data_migrations(&self) -> &[String] {
        &self.data_migrations
    }

    /// The `GlobalConfig` row, without `instanceId`, `createdAt` and `updatedAt`.
    pub fn global_config(&self) -> &serde_json::Value {
        &self.global_config
    }

    /// This baseline with `values` (column to value) written over its
    /// `GlobalConfig` row: what the data migrations it records as done wrote
    /// from this server's configuration, which the baseline's row, made with
    /// none, does not hold. The fingerprint stays the baseline's, so a run
    /// that stopped part way is taken up whatever the configuration.
    pub fn with_global_config_values(
        &self,
        values: &serde_json::Map<String, serde_json::Value>,
    ) -> Baseline {
        let mut baseline = self.clone();
        if let Some(row) = baseline.global_config.as_object_mut() {
            for (column, value) in values {
                row.insert(column.clone(), value.clone());
            }
        }
        baseline
    }

    /// This baseline without the record of the data migration `name`, one
    /// of [`DATA_MIGRATIONS_RUN_BY_THIS_RELEASE`], which the migrate job's
    /// data migration step then runs, as the Node release runs it on a new
    /// database. The fingerprint stays the baseline's.
    pub fn without_data_migration(&self, name: &str) -> Baseline {
        let mut baseline = self.clone();
        baseline.data_migrations.retain(|recorded| recorded != name);
        baseline
    }

    /// SHA-256 of the four files: which baseline an interrupted run applied.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// What a database holds, as far as the baseline is concerned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum DatabaseState {
    /// Nothing of OneUptime's but, perhaps, this release's own `ou_` tables.
    Empty,
    /// A run stopped part way through applying the baseline.
    Interrupted {
        /// Statements it applied: the next run starts at this one.
        next_statement: usize,
        /// The fingerprints of the baselines it applied (one, unless broken).
        fingerprints: Vec<String>,
    },
    /// The Node release, or an earlier run, migrated it.
    Migrated {
        /// Names in `migrations`.
        typeorm_migrations: BTreeSet<String>,
        /// Names in `DataMigrations` that are executed.
        data_migrations: BTreeSet<String>,
    },
    /// Tables of something else, and no `migrations` table.
    Foreign {
        /// A few of those tables.
        relations: Vec<String>,
    },
}

/// What a run does with the baseline, once it has looked at the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum BaselineStep {
    /// Applies it from statement `from_statement` (0 on an empty database).
    Apply {
        /// The first statement to apply.
        from_statement: usize,
        /// How many statements the baseline has.
        statements: usize,
    },
    /// The database holds it already.
    AlreadyApplied {
        /// TypeORM migrations the database has and this release does not
        /// know: a newer release migrated it.
        newer_typeorm_migrations: Vec<String>,
    },
}

/// Looks at the database `conn` is connected to.
pub async fn inspect_database(conn: &mut PgConnection) -> Result<DatabaseState, PgError> {
    let tables = sqlx::query(
        "SELECT to_regclass('public.migrations') IS NOT NULL AS migrations, \
                to_regclass('public.\"DataMigrations\"') IS NOT NULL AS data_migrations, \
                to_regclass('public.ou_baseline_progress') IS NOT NULL AS progress",
    )
    .fetch_one(&mut *conn)
    .await?;
    let has_migrations: bool = tables.try_get("migrations")?;
    let has_data_migrations: bool = tables.try_get("data_migrations")?;
    let has_progress: bool = tables.try_get("progress")?;

    if has_progress {
        let row = sqlx::query(
            "SELECT COALESCE(max(next_statement), 0)::bigint AS next_statement, \
                    COALESCE(array_agg(DISTINCT fingerprint) FILTER (WHERE fingerprint IS NOT NULL), '{}') AS fingerprints \
               FROM public.ou_baseline_progress",
        )
        .fetch_one(&mut *conn)
        .await?;
        let next_statement: i64 = row.try_get("next_statement")?;
        return Ok(DatabaseState::Interrupted {
            next_statement: usize::try_from(next_statement).unwrap_or(usize::MAX),
            fingerprints: row.try_get("fingerprints")?,
        });
    }

    if has_migrations {
        let typeorm_migrations: Vec<String> =
            sqlx::query_scalar("SELECT name::text FROM public.migrations")
                .fetch_all(&mut *conn)
                .await?;
        // A database from before data migrations were recorded has none.
        let data_migrations: Vec<String> = if has_data_migrations {
            sqlx::query_scalar("SELECT name::text FROM public.\"DataMigrations\" WHERE executed")
                .fetch_all(&mut *conn)
                .await?
        } else {
            Vec::new()
        };
        return Ok(DatabaseState::Migrated {
            typeorm_migrations: typeorm_migrations.into_iter().collect(),
            data_migrations: data_migrations.into_iter().collect(),
        });
    }

    let relations: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_catalog.pg_class c \
           JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
          WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'v', 'm', 'S', 'f') \
            AND c.relname NOT LIKE 'ou\\_%' \
          ORDER BY c.relname LIMIT 5",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(if relations.is_empty() {
        DatabaseState::Empty
    } else {
        DatabaseState::Foreign { relations }
    })
}

/// Decides what to do with `baseline` in a database in `state`, or why
/// nothing can be done.
pub fn decide(state: &DatabaseState, baseline: &Baseline) -> Result<BaselineStep, PgError> {
    match state {
        DatabaseState::Empty => Ok(BaselineStep::Apply {
            from_statement: 0,
            statements: baseline.statements.len(),
        }),
        DatabaseState::Interrupted {
            next_statement,
            fingerprints,
        } => {
            let same = fingerprints.iter().all(|f| f == baseline.fingerprint());
            if !same || *next_statement > baseline.statements.len() {
                return Err(PgError::BaselineChanged {
                    found: fingerprints.join(", "),
                    expected: baseline.fingerprint().to_string(),
                });
            }
            Ok(BaselineStep::Apply {
                from_statement: *next_statement,
                statements: baseline.statements.len(),
            })
        }
        DatabaseState::Foreign { relations } => Err(PgError::NotOneUptimeDatabase {
            relations: relations.clone(),
        }),
        DatabaseState::Migrated {
            typeorm_migrations,
            data_migrations,
        } => {
            let known: BTreeSet<&str> = baseline
                .typeorm_migrations
                .iter()
                .map(|m| m.name.as_str())
                .collect();
            let missing: Vec<&TypeOrmMigration> = baseline
                .typeorm_migrations
                .iter()
                .filter(|m| !typeorm_migrations.contains(&m.name))
                .collect();
            if let Some(first) = missing.first() {
                return Err(PgError::BehindBaseline {
                    missing: missing.len(),
                    first_missing: first.name.clone(),
                });
            }
            let missing_data: Vec<String> = baseline
                .data_migrations
                .iter()
                .filter(|name| !data_migrations.contains(*name))
                .filter(|name| !DATA_MIGRATIONS_NOT_YET_PORTED.contains(&name.as_str()))
                .filter(|name| !DATA_MIGRATIONS_RUN_BY_THIS_RELEASE.contains(&name.as_str()))
                .cloned()
                .collect();
            if !missing_data.is_empty() {
                return Err(PgError::DataMigrationsBehind {
                    missing: missing_data,
                });
            }
            Ok(BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: typeorm_migrations
                    .iter()
                    .filter(|name| !known.contains(name.as_str()))
                    .cloned()
                    .collect(),
            })
        }
    }
}

/// Applies `baseline` from statement `from`, `chunk_statements` statements
/// per transaction, then seeds its rows.
pub async fn apply_baseline(
    conn: &mut PgConnection,
    baseline: &Baseline,
    from: usize,
    chunk_statements: usize,
) -> Result<(), PgError> {
    (&mut *conn)
        .execute(
            "CREATE TABLE IF NOT EXISTS public.ou_baseline_progress (\
            next_statement integer PRIMARY KEY, \
            fingerprint text NOT NULL, \
            \"appliedAt\" timestamp with time zone NOT NULL DEFAULT now())",
        )
        .await?;

    let mut next = from;
    let rest = baseline.statements.get(from..).unwrap_or_default();
    for chunk in rest.chunks(chunk_statements.max(1)) {
        let mut tx = conn.begin().await?;
        (&mut *tx).execute(TRANSACTION_SETTINGS).await?;
        for (offset, statement) in chunk.iter().enumerate() {
            // Bundled schema baseline statements ship inside the binary.
            (&mut *tx)
                .execute(sqlx::AssertSqlSafe(statement.as_str()))
                .await
                .map_err(|err| PgError::BaselineStatement {
                    index: next + offset,
                    statement: preview(statement).to_string(),
                    reason: err.to_string(),
                })?;
        }
        next += chunk.len();
        sqlx::query(
            "INSERT INTO public.ou_baseline_progress (next_statement, fingerprint) VALUES ($1, $2)",
        )
        .bind(i32::try_from(next).unwrap_or(i32::MAX))
        .bind(baseline.fingerprint())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::debug!(
            next_statement = next,
            of = baseline.statements.len(),
            "baseline chunk applied"
        );
    }

    seed(conn, baseline).await
}

/// Seeds the rows the Node release's migrate job leaves in a new database,
/// and drops the progress table, in one transaction.
async fn seed(conn: &mut PgConnection, baseline: &Baseline) -> Result<(), PgError> {
    let mut tx = conn.begin().await?;
    (&mut *tx).execute(TRANSACTION_SETTINGS).await?;

    let timestamps: Vec<i64> = baseline
        .typeorm_migrations
        .iter()
        .map(|m| m.timestamp)
        .collect();
    let names: Vec<&str> = baseline
        .typeorm_migrations
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    // TypeORM inserts one row per migration, so ids count up from 1 in order.
    sqlx::query(
        "INSERT INTO public.migrations (id, \"timestamp\", name) \
         SELECT m.ord, m.ts, m.name FROM unnest($1::bigint[], $2::varchar[]) WITH ORDINALITY AS m(ts, name, ord)",
    )
    .bind(&timestamps)
    .bind(&names)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "SELECT pg_catalog.setval(pg_catalog.pg_get_serial_sequence('public.migrations', 'id'), \
                (SELECT max(id) FROM public.migrations), true)",
    )
    .execute(&mut *tx)
    .await?;

    // Executed in order, as the Node release executes them.
    sqlx::query(
        "INSERT INTO public.\"DataMigrations\" (version, name, executed, \"executedAt\", \"createdByActorType\") \
         SELECT 1, d.name, true, pg_catalog.clock_timestamp(), 'System' \
           FROM unnest($1::varchar[]) WITH ORDINALITY AS d(name, ord) ORDER BY d.ord",
    )
    .bind(baseline.data_migrations())
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO public.\"GlobalConfig\" \
         SELECT * FROM pg_catalog.jsonb_populate_record(NULL::public.\"GlobalConfig\", \
            $1::jsonb || pg_catalog.jsonb_build_object('instanceId', public.uuid_generate_v4(), \
                                                       'createdAt', pg_catalog.now(), \
                                                       'updatedAt', pg_catalog.now()))",
    )
    .bind(baseline.global_config())
    .execute(&mut *tx)
    .await?;

    (&mut *tx)
        .execute("DROP TABLE public.ou_baseline_progress")
        .await?;
    tx.commit().await?;
    Ok(())
}

/// The start of a statement, for messages.
pub(crate) fn preview(statement: &str) -> &str {
    let limit = 200.min(statement.len());
    let mut end = limit;
    while !statement.is_char_boundary(end) {
        end -= 1;
    }
    &statement[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = "CREATE TABLE public.migrations (id integer NOT NULL, \"timestamp\" bigint NOT NULL, name character varying NOT NULL);";
    const TSV: &str = "1\tFirst1\n2\tSecond2\n";
    const DATA: &str = "SeedOne\nUpdateGlobalConfigFromEnv\n";
    const CONFIG: &str = r#"{"_id": "00000000-0000-0000-0000-000000000000"}"#;

    fn baseline() -> Result<Baseline, PgError> {
        Baseline::parse(SCHEMA, TSV, DATA, CONFIG)
    }

    fn reason(result: Result<Baseline, PgError>) -> String {
        result.err().map(|err| err.to_string()).unwrap_or_default()
    }

    #[test]
    fn the_embedded_baseline_is_the_node_releases() -> Result<(), Box<dyn std::error::Error>> {
        let embedded = Baseline::embedded()?;
        // The same parse, cached.
        assert!(std::ptr::eq(embedded, Baseline::embedded()?));
        assert!(embedded.statements().len() > 9_000);
        assert!(embedded
            .statements()
            .iter()
            .any(|s| s.starts_with("CREATE TABLE public.\"GlobalConfig\"")));
        let first = embedded
            .typeorm_migrations()
            .first()
            .ok_or("no migrations")?;
        assert_eq!(first.name, "InitialMigration1717605043663");
        assert!(embedded
            .typeorm_migrations()
            .windows(2)
            .all(|pair| pair[0].timestamp <= pair[1].timestamp));
        assert!(embedded
            .data_migrations()
            .iter()
            .any(|name| name == "AddDefaultGlobalConfig"));
        assert_eq!(
            embedded.global_config()["_id"],
            "00000000-0000-0000-0000-000000000000"
        );
        assert!(embedded.global_config().get("instanceId").is_none());
        assert_eq!(embedded.fingerprint().len(), 64);
        Ok(())
    }

    #[test]
    fn a_baseline_reads_its_four_files() -> Result<(), PgError> {
        let parsed = Baseline::parse(
            SCHEMA,
            "\n1\tFirst1\n\n2\t Second2 \n",
            " SeedOne \n\n",
            CONFIG,
        )?;
        assert_eq!(parsed.statements().len(), 1);
        assert_eq!(
            parsed.typeorm_migrations(),
            &[
                TypeOrmMigration {
                    timestamp: 1,
                    name: "First1".to_string()
                },
                TypeOrmMigration {
                    timestamp: 2,
                    name: "Second2".to_string()
                }
            ]
        );
        assert_eq!(parsed.data_migrations(), &["SeedOne".to_string()]);
        // Every file counts towards the fingerprint.
        let other = Baseline::parse(SCHEMA, TSV, "SeedTwo\n", CONFIG)?;
        assert_ne!(baseline()?.fingerprint(), other.fingerprint());
        assert_eq!(baseline()?.fingerprint(), baseline()?.fingerprint());
        Ok(())
    }

    #[test]
    fn broken_baselines_are_refused() {
        assert!(reason(Baseline::parse("-- nothing", TSV, DATA, CONFIG)).contains("no statements"));
        assert!(
            reason(Baseline::parse("\\restrict abc", TSV, DATA, CONFIG)).contains("psql command")
        );
        assert!(reason(Baseline::parse(SCHEMA, "x\tFirst\n", DATA, CONFIG)).contains("line 1"));
        assert!(reason(Baseline::parse(SCHEMA, "1 First\n", DATA, CONFIG)).contains("line 1"));
        assert!(reason(Baseline::parse(SCHEMA, "1\t \n", DATA, CONFIG)).contains("line 1"));
        assert!(reason(Baseline::parse(SCHEMA, "1\tA\n2\tA\n", DATA, CONFIG)).contains("A twice"));
        assert!(reason(Baseline::parse(SCHEMA, "\n", DATA, CONFIG)).contains("no migration"));
        assert!(reason(Baseline::parse(SCHEMA, TSV, "A\nA\n", CONFIG)).contains("A twice"));
        assert!(reason(Baseline::parse(SCHEMA, TSV, DATA, "{")).contains("global_config.json"));
        assert!(reason(Baseline::parse(SCHEMA, TSV, DATA, "{}")).contains("_id"));
    }

    #[test]
    fn an_empty_database_gets_the_whole_baseline() -> Result<(), PgError> {
        let b = baseline()?;
        assert_eq!(
            decide(&DatabaseState::Empty, &b)?,
            BaselineStep::Apply {
                from_statement: 0,
                statements: 1
            }
        );
        Ok(())
    }

    #[test]
    fn an_interrupted_run_is_taken_up_only_with_its_own_baseline() -> Result<(), PgError> {
        let b = baseline()?;
        let resumed = DatabaseState::Interrupted {
            next_statement: 1,
            fingerprints: vec![b.fingerprint().to_string()],
        };
        assert_eq!(
            decide(&resumed, &b)?,
            BaselineStep::Apply {
                from_statement: 1,
                statements: 1
            }
        );
        let fresh = DatabaseState::Interrupted {
            next_statement: 0,
            fingerprints: Vec::new(),
        };
        assert!(matches!(
            decide(&fresh, &b)?,
            BaselineStep::Apply {
                from_statement: 0,
                ..
            }
        ));

        let other = DatabaseState::Interrupted {
            next_statement: 1,
            fingerprints: vec!["another".to_string()],
        };
        assert!(matches!(
            decide(&other, &b),
            Err(PgError::BaselineChanged { found, .. }) if found == "another"
        ));
        let past_the_end = DatabaseState::Interrupted {
            next_statement: 2,
            fingerprints: vec![b.fingerprint().to_string()],
        };
        assert!(matches!(
            decide(&past_the_end, &b),
            Err(PgError::BaselineChanged { .. })
        ));
        Ok(())
    }

    #[test]
    fn a_foreign_database_is_left_alone() -> Result<(), PgError> {
        let state = DatabaseState::Foreign {
            relations: vec!["orders".to_string()],
        };
        assert!(matches!(
            decide(&state, &baseline()?),
            Err(PgError::NotOneUptimeDatabase { relations }) if relations == ["orders"]
        ));
        Ok(())
    }

    fn migrated(typeorm: &[&str], data: &[&str]) -> DatabaseState {
        DatabaseState::Migrated {
            typeorm_migrations: typeorm.iter().map(|s| s.to_string()).collect(),
            data_migrations: data.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn a_migrated_database_must_hold_the_whole_baseline() -> Result<(), PgError> {
        let b = baseline()?;
        // Up to date; the env-reading data migration, which migrate runs
        // itself, is not required.
        assert_eq!(
            decide(&migrated(&["First1", "Second2"], &["SeedOne"]), &b)?,
            BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: Vec::new()
            }
        );
        // A newer release migrated it.
        assert_eq!(
            decide(
                &migrated(
                    &["First1", "Second2", "Third3"],
                    &["SeedOne", "UpdateGlobalConfigFromEnv"]
                ),
                &b
            )?,
            BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: vec!["Third3".to_string()]
            }
        );
        // An older release migrated it.
        assert!(matches!(
            decide(&migrated(&["First1"], &["SeedOne"]), &b),
            Err(PgError::BehindBaseline { missing: 1, first_missing }) if first_missing == "Second2"
        ));
        // Its data migrations did not all run.
        assert!(matches!(
            decide(&migrated(&["First1", "Second2"], &[]), &b),
            Err(PgError::DataMigrationsBehind { missing }) if missing == ["SeedOne"]
        ));
        Ok(())
    }

    #[test]
    fn the_configurations_values_are_written_over_the_seeded_row() -> Result<(), PgError> {
        let b = baseline()?;
        let mut values = serde_json::Map::new();
        values.insert(
            "smtpHost".to_string(),
            serde_json::json!("mail.example.com"),
        );
        values.insert(
            "_id".to_string(),
            serde_json::json!(b.global_config()["_id"]),
        );
        let seeded = b.with_global_config_values(&values);
        assert_eq!(seeded.global_config()["smtpHost"], "mail.example.com");
        assert_eq!(seeded.fingerprint(), b.fingerprint());
        assert_eq!(seeded.data_migrations(), b.data_migrations());
        // Or left for the data migration step to run.
        let pending = b.without_data_migration("SeedOne");
        assert!(!pending.data_migrations().contains(&"SeedOne".to_string()));
        assert_eq!(
            pending.data_migrations().len(),
            b.data_migrations().len() - 1
        );
        assert_eq!(pending.fingerprint(), b.fingerprint());
        // A row that is not an object (never one parse accepts) is left as it is.
        let mut odd = b.clone();
        odd.global_config = serde_json::json!(["not", "a", "row"]);
        assert_eq!(
            odd.with_global_config_values(&values).global_config(),
            &serde_json::json!(["not", "a", "row"])
        );
        Ok(())
    }

    #[test]
    fn previews_stop_at_a_character() {
        assert_eq!(preview("SELECT 1"), "SELECT 1");
        assert_eq!(preview(&"a".repeat(300)).len(), 200);
        assert_eq!(preview(&format!("{}é", "a".repeat(199))).len(), 199);
    }

    #[test]
    fn states_and_steps_serialize_with_a_kind() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_value(DatabaseState::Empty)?,
            serde_json::json!({"kind": "empty"})
        );
        let step = BaselineStep::Apply {
            from_statement: 3,
            statements: 9,
        };
        let value = serde_json::to_value(&step)?;
        assert_eq!(
            value,
            serde_json::json!({"kind": "apply", "fromStatement": 3, "statements": 9})
        );
        assert_eq!(serde_json::from_value::<BaselineStep>(value)?, step);
        Ok(())
    }
}
