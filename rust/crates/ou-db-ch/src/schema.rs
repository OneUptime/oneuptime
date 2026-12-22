//! The ClickHouse tables and materialized views the Node release's migrate
//! job creates, applied by this release.
//!
//! `baseline/schema.sql` holds them as ClickHouse prints them (`SHOW CREATE`),
//! written by `Scripts/RustCodegen/GenerateDatabaseBaseline.js` from a real
//! run of the Node migrate job: the storage tables, then the Distributed
//! tables over them, then the materialized views, each after an
//! `-- ou:statement <name>` line. Their database and cluster are written
//! `__OU_DATABASE__` and `__OU_CLUSTER__`, which `CLICKHOUSE_DATABASE` and
//! `CLICKHOUSE_CLUSTER_NAME` fill in.
//!
//! Every install runs ClickHouse as a cluster (one node with an embedded
//! Keeper by default, `Clickhouse/config.d/cluster.xml`), and the Node release
//! creates everything `ON CLUSTER`, as this does; a ClickHouse without the
//! cluster is refused, as the Node release refuses it.
//!
//! A table that exists is left as it is, and then has to have every column
//! the baseline gives it: one that lacks some was last migrated by an older
//! release, which the Node release's migrate job brings up to date.

use crate::client::{ClickHouseClient, ClickHouseError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const BASELINE_SQL: &str = include_str!("../baseline/schema.sql");
const STATEMENT_MARKER: &str = "-- ou:statement ";
const DATABASE_PLACEHOLDER: &str = "__OU_DATABASE__";
const CLUSTER_PLACEHOLDER: &str = "__OU_CLUSTER__";
const DISTRIBUTED_ENGINE: &str = "ENGINE = Distributed(";

/// What a baseline statement creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObjectKind {
    /// A table: a storage table, or a Distributed table over one.
    Table,
    /// A materialized view.
    MaterializedView,
}

/// Column definition parsed from a baseline `CREATE TABLE` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineColumnDef {
    /// Column name (unquoted).
    pub name: String,
    /// Column type, default, and codec clause without trailing comma.
    pub definition: String,
}

/// Skip index definition parsed from a baseline `CREATE TABLE` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineSkipIndex {
    /// Skip index name (e.g. `idx_severity`).
    pub name: String,
    /// Full definition following `INDEX ` (without trailing comma).
    pub definition: String,
}

/// Projection definition parsed from a baseline `CREATE TABLE` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineProjection {
    /// Projection name (e.g. `proj_severity_histogram_v2`).
    pub name: String,
    /// Full definition following `PROJECTION ` (without trailing comma).
    pub definition: String,
}

/// One table or materialized view of the baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineObject {
    name: String,
    kind: ObjectKind,
    columns: Vec<String>,
    column_definitions: Vec<BaselineColumnDef>,
    skip_indexes: Vec<BaselineSkipIndex>,
    projections: Vec<BaselineProjection>,
    statement: String,
}

impl BaselineObject {
    /// Its name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it is.
    pub fn kind(&self) -> ObjectKind {
        self.kind
    }

    /// Its columns.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Its parsed column definitions (`name` + type/default/codec).
    pub fn column_definitions(&self) -> &[BaselineColumnDef] {
        &self.column_definitions
    }

    /// Its parsed skip indexes (`INDEX ...`).
    pub fn skip_indexes(&self) -> &[BaselineSkipIndex] {
        &self.skip_indexes
    }

    /// Its parsed projections (`PROJECTION ...`).
    pub fn projections(&self) -> &[BaselineProjection] {
        &self.projections
    }

    /// Whether this object uses the ClickHouse `Distributed` engine.
    pub fn is_distributed(&self) -> bool {
        self.statement.contains(DISTRIBUTED_ENGINE)
    }

    /// Whether this object is a local storage table (`Table` and not `Distributed`).
    pub fn is_storage_table(&self) -> bool {
        self.kind == ObjectKind::Table && !self.is_distributed()
    }

    /// Whether this materialized view writes into an explicit target table (`TO <db>.<table>`)
    /// rather than owning an implicit `.inner` storage table.
    pub fn uses_explicit_to_table(&self) -> bool {
        self.kind == ObjectKind::MaterializedView && self.statement.contains(" TO __OU_DATABASE__.")
    }

    /// Its statement as the baseline holds it, placeholders and all.
    pub fn statement(&self) -> &str {
        &self.statement
    }

    /// Finds a column definition by exact column name.
    pub fn find_column_def(&self, name: &str) -> Option<&BaselineColumnDef> {
        self.column_definitions.iter().find(|c| c.name == name)
    }

    /// Finds a skip index definition by exact index name.
    pub fn find_skip_index(&self, name: &str) -> Option<&BaselineSkipIndex> {
        self.skip_indexes.iter().find(|i| i.name == name)
    }

    /// The table's `TTL ...` expression, if its baseline statement declares one.
    pub fn ttl_expression(&self) -> Option<&str> {
        self.statement
            .lines()
            .find_map(|line| line.trim().strip_prefix("TTL "))
            .map(str::trim)
            .filter(|expr| !expr.is_empty())
    }

    /// For a materialized view, its `SELECT ...` body (with `__OU_DATABASE__`
    /// placeholders intact so [`ClusterTarget::render_sql`] fills them in).
    pub fn materialized_view_select(&self) -> Option<&str> {
        if self.kind != ObjectKind::MaterializedView {
            return None;
        }
        let marker = "\nAS SELECT";
        if let Some(pos) = self.statement.find(marker) {
            return Some(self.statement[pos + 4..].trim());
        }
        let inline = " AS SELECT";
        self.statement
            .find(inline)
            .map(|pos| self.statement[pos + 4..].trim())
    }
}

impl BaselineColumnDef {
    /// Extracts the `DEFAULT <expr>` expression from this column definition,
    /// stopping before any trailing `CODEC(...)` clause.
    pub fn default_expression(&self) -> Option<&str> {
        let pos = self.definition.find(" DEFAULT ")?;
        let after = &self.definition[pos + " DEFAULT ".len()..];
        let end = after.find(" CODEC(").unwrap_or(after.len());
        let expr = after[..end].trim();
        (!expr.is_empty()).then_some(expr)
    }

    /// Extracts the inner codec specification from `CODEC(...)`, if present.
    pub fn codec(&self) -> Option<&str> {
        let pos = self.definition.find("CODEC(")?;
        let after = &self.definition[pos + "CODEC(".len()..];
        let mut depth = 1usize;
        for (idx, ch) in after.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        let inner = after[..idx].trim();
                        return (!inner.is_empty()).then_some(inner);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

/// Whether `name` is a table OneUptime writes rows to by that name: one of the
/// baseline's Distributed tables, which every model's rows go through.
pub fn is_analytics_table(name: &str) -> bool {
    ClickHouseBaseline::embedded().is_ok_and(|baseline| {
        baseline
            .objects()
            .iter()
            .any(|object| object.is_distributed() && object.name() == name)
    })
}

/// Table in the target ClickHouse database recording applied schema migrations.
pub const SCHEMA_MIGRATIONS_TABLE: &str = "ou_ch_schema_migrations";

/// A versioned, idempotent ClickHouse schema or data migration applied `ON CLUSTER`
/// and recorded in [`SCHEMA_MIGRATIONS_TABLE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClickHouseSchemaMigration {
    /// Stable unique migration name (e.g. `"20261216_001_normalize_log_severity_text"`).
    pub name: &'static str,
    /// Human-readable description of what this migration changes.
    pub description: &'static str,
    /// Tables that must exist in the target baseline/database before running.
    pub required_tables: &'static [&'static str],
    /// SQL statements with optional `__OU_DATABASE__` and `__OU_CLUSTER__` placeholders.
    pub statements: &'static [&'static str],
}

/// Built-in ClickHouse schema/repair migrations shipped with this release.
pub const BUILTIN_CLICKHOUSE_MIGRATIONS: &[ClickHouseSchemaMigration] = &[
    ClickHouseSchemaMigration {
        name: "20261216_001_normalize_log_severity_text",
        description: "Canonicalize non-OneUptime LogItemV3Local severityText values (INFO/WARN/ERROR/etc.) to OneUptime's 7 canonical severity words",
        required_tables: &["LogItemV3Local"],
        statements: &[
            "ALTER TABLE __OU_DATABASE__.LogItemV3Local ON CLUSTER '__OU_CLUSTER__' \
             UPDATE severityText = multiIf(\
                 severityNumber >= 21, 'Fatal', \
                 severityNumber >= 17, 'Error', \
                 severityNumber >= 13, 'Warning', \
                 severityNumber >= 9, 'Information', \
                 severityNumber >= 5, 'Debug', \
                 severityNumber >= 1, 'Trace', \
                 lowerUTF8(trimBoth(severityText)) IN ('fatal', 'ftl', 'crit', 'critical', 'alert', 'emerg', 'emergency', 'panic', 'dpanic', 'catastrophic'), 'Fatal', \
                 lowerUTF8(trimBoth(severityText)) IN ('error', 'err', 'severe', 'fail', 'failed', 'failure'), 'Error', \
                 lowerUTF8(trimBoth(severityText)) IN ('warning', 'warn', 'wrn'), 'Warning', \
                 lowerUTF8(trimBoth(severityText)) IN ('information', 'info', 'inf', 'notice', 'ok', 'normal'), 'Information', \
                 lowerUTF8(trimBoth(severityText)) IN ('debug', 'dbg'), 'Debug', \
                 lowerUTF8(trimBoth(severityText)) IN ('trace', 'trc', 'verbose', 'vrb', 'finest', 'finer', 'fine', 'all', 'silly'), 'Trace', \
                 'Unspecified'\
             ) \
             WHERE severityText NOT IN ('Fatal', 'Error', 'Warning', 'Information', 'Debug', 'Trace', 'Unspecified') \
             SETTINGS mutations_sync = 1",
        ],
    },
];

/// Returns the ordered list of built-in ClickHouse migrations shipped with this release.
pub fn builtin_clickhouse_migrations() -> &'static [ClickHouseSchemaMigration] {
    BUILTIN_CLICKHOUSE_MIGRATIONS
}

/// The ClickHouse baseline: every table and materialized view, in the order
/// they are created.
#[derive(Debug, Clone)]
pub struct ClickHouseBaseline {
    objects: Vec<BaselineObject>,
}

impl ClickHouseBaseline {
    /// The baseline built into this release.
    pub fn embedded() -> Result<&'static ClickHouseBaseline, ClickHouseError> {
        static EMBEDDED: OnceLock<Result<ClickHouseBaseline, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| ClickHouseBaseline::read(BASELINE_SQL))
            .as_ref()
            .map_err(String::clone)
            .map_err(ClickHouseError::Schema)
    }

    /// Reads a baseline written as `baseline/schema.sql` is.
    pub fn parse(text: &str) -> Result<Self, ClickHouseError> {
        Self::read(text).map_err(ClickHouseError::Schema)
    }

    /// `parse`, with the reason a baseline is broken as text.
    fn read(text: &str) -> Result<Self, String> {
        let mut objects: Vec<BaselineObject> = Vec::new();
        let mut names = BTreeSet::new();
        let mut current: Option<(String, Vec<&str>)> = None;
        for line in text.lines() {
            if let Some(name) = line.strip_prefix(STATEMENT_MARKER) {
                if let Some((name, lines)) = current.take() {
                    objects.push(object(name, &lines)?);
                }
                if !names.insert(name.trim().to_string()) {
                    return Err(invalid(format!("{} is created twice", name.trim())));
                }
                current = Some((name.trim().to_string(), Vec::new()));
            } else if let Some((_, lines)) = current.as_mut() {
                lines.push(line);
            }
        }
        if let Some((name, lines)) = current.take() {
            objects.push(object(name, &lines)?);
        }
        if objects.is_empty() {
            return Err(invalid("it creates nothing".to_string()));
        }
        Ok(Self { objects })
    }

    /// Its tables and materialized views, in the order they are created.
    pub fn objects(&self) -> &[BaselineObject] {
        &self.objects
    }

    /// Finds an object in the baseline by exact table or view name.
    pub fn find_object(&self, name: &str) -> Option<&BaselineObject> {
        self.objects.iter().find(|o| o.name == name)
    }
}

fn invalid(reason: String) -> String {
    format!("the baseline is broken: {reason}")
}

fn object(name: String, lines: &[&str]) -> Result<BaselineObject, String> {
    let statement = lines.join("\n").trim().to_string();
    let table_head = format!("CREATE TABLE {DATABASE_PLACEHOLDER}.{name}");
    let view_head = format!("CREATE MATERIALIZED VIEW {DATABASE_PLACEHOLDER}.{name} ");
    let kind = if statement.starts_with(&format!("{table_head}\n")) {
        ObjectKind::Table
    } else if statement.starts_with(&view_head) {
        ObjectKind::MaterializedView
    } else {
        return Err(invalid(format!(
            "the statement for {name} does not create {DATABASE_PLACEHOLDER}.{name}"
        )));
    };
    let mut columns = Vec::new();
    let mut column_definitions = Vec::new();
    let mut skip_indexes = Vec::new();
    let mut projections = Vec::new();

    let stmt_lines: Vec<&str> = statement.lines().collect();
    let mut idx = 0usize;
    while idx < stmt_lines.len() {
        let line = stmt_lines[idx];
        if line.starts_with("ENGINE = ") || line.starts_with("AS SELECT") {
            break;
        }
        if let Some(rest) = line.strip_prefix("    `") {
            if let Some((column, after)) = rest.split_once('`') {
                let def = after.trim().trim_end_matches(',').trim();
                columns.push(column.to_string());
                column_definitions.push(BaselineColumnDef {
                    name: column.to_string(),
                    definition: def.to_string(),
                });
            }
        } else if let Some(rest) = line.strip_prefix("    INDEX ") {
            let def = rest.trim().trim_end_matches(',').trim();
            if let Some(idx_name) = def.split_whitespace().next() {
                skip_indexes.push(BaselineSkipIndex {
                    name: idx_name.to_string(),
                    definition: def.to_string(),
                });
            }
        } else if let Some(rest) = line.strip_prefix("    PROJECTION ") {
            let first = rest.trim();
            if let Some(proj_name) = first.split_whitespace().next() {
                let mut block_lines = vec![first.to_string()];
                let mut depth: i32 = first
                    .chars()
                    .map(|c| match c {
                        '(' => 1,
                        ')' => -1,
                        _ => 0,
                    })
                    .sum();
                let mut saw_paren = first.contains('(');
                while (!saw_paren || depth > 0) && idx + 1 < stmt_lines.len() {
                    idx += 1;
                    let next_line = stmt_lines[idx];
                    if next_line.contains('(') {
                        saw_paren = true;
                    }
                    for c in next_line.chars() {
                        match c {
                            '(' => depth += 1,
                            ')' => depth -= 1,
                            _ => {}
                        }
                    }
                    block_lines.push(next_line.trim().to_string());
                }
                let def = block_lines
                    .join("\n")
                    .trim()
                    .trim_end_matches(',')
                    .trim()
                    .to_string();
                projections.push(BaselineProjection {
                    name: proj_name.to_string(),
                    definition: def,
                });
            }
        }
        idx += 1;
    }

    if columns.is_empty() {
        return Err(invalid(format!("{name} has no columns")));
    }
    Ok(BaselineObject {
        name,
        kind,
        columns,
        column_definitions,
        skip_indexes,
        projections,
        statement,
    })
}

/// Where the baseline goes: `CLICKHOUSE_DATABASE`, `CLICKHOUSE_CLUSTER_NAME`
/// and `CLICKHOUSE_SHARDING_KEY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterTarget {
    database: String,
    cluster: String,
    sharding_key: Option<String>,
}

impl ClusterTarget {
    /// The database `database` on the cluster `cluster`, each table sharded
    /// by its own key unless `sharding_key` replaces them all.
    pub fn new(
        database: &str,
        cluster: &str,
        sharding_key: Option<&str>,
    ) -> Result<Self, ClickHouseError> {
        let database = database.trim();
        let cluster = cluster.trim();
        let plain = |text: &str, extra: &[char]| {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || extra.contains(&c))
        };
        if !plain(database, &[]) {
            return Err(ClickHouseError::Schema(format!(
                "CLICKHOUSE_DATABASE must be letters, digits and underscores, not {database:?}"
            )));
        }
        if !plain(cluster, &['-', '.']) {
            return Err(ClickHouseError::Schema(format!(
                "CLICKHOUSE_CLUSTER_NAME must be letters, digits, '_', '-' and '.', not {cluster:?}"
            )));
        }
        Ok(Self {
            database: database.to_string(),
            cluster: cluster.to_string(),
            sharding_key: sharding_key
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_string),
        })
    }

    /// The database.
    pub fn database(&self) -> &str {
        &self.database
    }

    /// The cluster.
    pub fn cluster(&self) -> &str {
        &self.cluster
    }

    /// Renders `__OU_DATABASE__` and `__OU_CLUSTER__` placeholders inside a SQL statement.
    pub fn render_sql(&self, sql: &str) -> String {
        sql.replace(DATABASE_PLACEHOLDER, &self.database)
            .replace(CLUSTER_PLACEHOLDER, &self.cluster)
    }

    /// Renders an idempotent `ALTER TABLE ... ON CLUSTER ... ADD COLUMN IF NOT EXISTS` DDL.
    pub fn render_add_column(&self, table: &str, col: &BaselineColumnDef) -> String {
        format!(
            "ALTER TABLE {}.{} ON CLUSTER '{}' ADD COLUMN IF NOT EXISTS `{}` {}",
            self.database, table, self.cluster, col.name, col.definition
        )
    }

    /// Renders an idempotent `ALTER TABLE ... ON CLUSTER ... ADD INDEX IF NOT EXISTS` DDL.
    pub fn render_add_index(&self, table: &str, index: &BaselineSkipIndex) -> String {
        format!(
            "ALTER TABLE {}.{} ON CLUSTER '{}' ADD INDEX IF NOT EXISTS {}",
            self.database, table, self.cluster, index.definition
        )
    }

    /// Renders an idempotent `ALTER TABLE ... ON CLUSTER ... ADD PROJECTION IF NOT EXISTS` DDL.
    pub fn render_add_projection(&self, table: &str, proj: &BaselineProjection) -> String {
        format!(
            "ALTER TABLE {}.{} ON CLUSTER '{}' ADD PROJECTION IF NOT EXISTS {}",
            self.database, table, self.cluster, proj.definition
        )
    }

    /// The statement that creates `object` here, if it is not there yet.
    pub fn render(&self, object: &BaselineObject) -> String {
        let (keyword, head_end) = match object.kind {
            ObjectKind::Table => ("CREATE TABLE", "CREATE TABLE".len()),
            ObjectKind::MaterializedView => {
                ("CREATE MATERIALIZED VIEW", "CREATE MATERIALIZED VIEW".len())
            }
        };
        let name_end = head_end + 1 + DATABASE_PLACEHOLDER.len() + 1 + object.name.len();
        let rest = &object.statement[name_end..];
        let mut statement = format!(
            "{keyword} IF NOT EXISTS {}.{} ON CLUSTER '{}'{}",
            self.database,
            object.name,
            self.cluster,
            rest.replace(DATABASE_PLACEHOLDER, &self.database)
                .replace(CLUSTER_PLACEHOLDER, &self.cluster)
        );
        if let Some(key) = &self.sharding_key {
            statement = with_sharding_key(&statement, key);
        }
        statement
    }

    /// Renders a `CREATE OR REPLACE TABLE` DDL statement for `object`
    /// (used when replacing a `Distributed` table wrapper whose local storage
    /// schema changed, e.g. `MigrateMetricAggregatesToStrictSchema`).
    pub fn render_replace(&self, object: &BaselineObject) -> String {
        let rendered = self.render(object);
        rendered.replacen("CREATE TABLE IF NOT EXISTS ", "CREATE OR REPLACE TABLE ", 1)
    }
}

/// `statement` with the sharding key of its Distributed engine (the fourth
/// argument, the rest of its line) replaced by `key`.
fn with_sharding_key(statement: &str, key: &str) -> String {
    statement
        .lines()
        .map(|line| match line.strip_prefix(DISTRIBUTED_ENGINE) {
            Some(arguments) => {
                // Three quoted arguments: cluster, database, table.
                let mut end = 0;
                for _ in 0..3 {
                    match arguments[end..].find("', ") {
                        Some(at) => end += at + 3,
                        None => return line.to_string(),
                    }
                }
                format!("{DISTRIBUTED_ENGINE}{}{key})", &arguments[..end])
            }
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `apply_clickhouse_baseline` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseSchemaReport {
    /// The database was created.
    pub database_created: bool,
    /// Tables and materialized views created, in order.
    pub created: Vec<String>,
    /// Those that were there already.
    pub existing: usize,
    /// Missing columns added to existing tables (`table -> columns`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub added_columns: BTreeMap<String, Vec<String>>,
    /// Missing skip indexes added to existing storage tables (`table -> index names`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub added_indexes: BTreeMap<String, Vec<String>>,
    /// Missing projections added to existing storage tables (`table -> projection names`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub added_projections: BTreeMap<String, Vec<String>>,
    /// Versioned ClickHouse schema migrations applied during this run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_migrations: Vec<String>,
}

/// What `apply_clickhouse_baseline` would do, found without changing anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseSchemaPlan {
    /// The cluster is defined on the server.
    pub cluster_found: bool,
    /// The database exists.
    pub database_exists: bool,
    /// Tables and materialized views it would create.
    pub missing: Vec<String>,
    /// Columns that existing tables lack and that will be added via `ALTER TABLE ... ADD COLUMN`.
    pub missing_columns: BTreeMap<String, Vec<String>>,
    /// Skip indexes that existing storage tables lack and that will be added.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub missing_indexes: BTreeMap<String, Vec<String>>,
    /// Projections that existing storage tables lack and that will be added.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub missing_projections: BTreeMap<String, Vec<String>>,
    /// Built-in ClickHouse schema migrations not yet recorded in [`SCHEMA_MIGRATIONS_TABLE`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_migrations: Vec<String>,
}

fn applicable_builtin_migrations(baseline: &ClickHouseBaseline) -> Vec<ClickHouseSchemaMigration> {
    let names: BTreeSet<&str> = baseline.objects.iter().map(|o| o.name.as_str()).collect();
    BUILTIN_CLICKHOUSE_MIGRATIONS
        .iter()
        .copied()
        .filter(|m| m.required_tables.iter().all(|req| names.contains(req)))
        .collect()
}

/// Inspects which migrations in `migrations` have not yet been recorded in
/// [`SCHEMA_MIGRATIONS_TABLE`] in `target.database`.
pub async fn plan_clickhouse_migrations(
    client: &ClickHouseClient,
    target: &ClusterTarget,
    migrations: &[ClickHouseSchemaMigration],
) -> Result<Vec<String>, ClickHouseError> {
    if migrations.is_empty() {
        return Ok(Vec::new());
    }
    let cluster_hosts = query_cluster_hosts(client, target).await.ok();
    let applied = applied_migration_names(client, target, cluster_hosts).await?;
    Ok(migrations
        .iter()
        .filter(|m| !applied.contains(m.name))
        .map(|m| m.name.to_string())
        .collect())
}

/// Creates [`SCHEMA_MIGRATIONS_TABLE`] `ON CLUSTER` if needed and executes every
/// unapplied migration in `migrations` in order, recording each applied name.
pub async fn apply_clickhouse_migrations(
    client: &ClickHouseClient,
    target: &ClusterTarget,
    migrations: &[ClickHouseSchemaMigration],
) -> Result<Vec<String>, ClickHouseError> {
    if migrations.is_empty() {
        return Ok(Vec::new());
    }
    let create_table_sql = format!(
        "CREATE TABLE IF NOT EXISTS {}.{} ON CLUSTER '{}' \
         (`name` String, `appliedAt` DateTime DEFAULT now()) \
         ENGINE = ReplicatedMergeTree('/clickhouse/tables/{{uuid}}/{{shard}}', '{{replica}}') \
         ORDER BY name",
        target.database, SCHEMA_MIGRATIONS_TABLE, target.cluster
    );
    client
        .execute_on_server(&create_table_sql)
        .await
        .map_err(|err| {
            ClickHouseError::Schema(format!("creating {SCHEMA_MIGRATIONS_TABLE} failed: {err}"))
        })?;

    let cluster_hosts = query_cluster_hosts(client, target).await.ok();
    let applied_existing = applied_migration_names(client, target, cluster_hosts).await?;
    let mut newly_applied = Vec::new();
    for migration in migrations {
        if applied_existing.contains(migration.name) {
            continue;
        }
        for sql in migration.statements {
            let rendered = target.render_sql(sql);
            client.execute_on_server(&rendered).await.map_err(|err| {
                ClickHouseError::Schema(format!(
                    "ClickHouse migration {} failed: {err}",
                    migration.name
                ))
            })?;
        }
        let escaped = migration.name.replace('\'', "''");
        let insert_sql = format!(
            "INSERT INTO {}.{} (`name`) VALUES ('{escaped}')",
            target.database, SCHEMA_MIGRATIONS_TABLE
        );
        client.execute_on_server(&insert_sql).await.map_err(|err| {
            ClickHouseError::Schema(format!(
                "recording ClickHouse migration {} failed: {err}",
                migration.name
            ))
        })?;
        newly_applied.push(migration.name.to_string());
    }
    Ok(newly_applied)
}

async fn applied_migration_names(
    client: &ClickHouseClient,
    target: &ClusterTarget,
    cluster_hosts: Option<ClusterHosts>,
) -> Result<BTreeSet<String>, ClickHouseError> {
    let multi_node_hosts = cluster_hosts.filter(|h| h.hosts > 1 || (h.hosts > 0 && !h.is_local));
    if let Some(hosts) = multi_node_hosts {
        let cluster_exists_sql = format!(
            "SELECT count() FROM clusterAllReplicas('{}', system.tables) \
             WHERE database = '{}' AND name = '{}' FORMAT TSVRaw",
            target.cluster, target.database, SCHEMA_MIGRATIONS_TABLE
        );
        let table_hosts = query_count(client, &cluster_exists_sql).await?;
        if table_hosts == 0 {
            return Ok(BTreeSet::new());
        }
        if table_hosts >= hosts.hosts {
            let text = client
                .execute_on_server(&format!(
                    "SELECT DISTINCT name FROM clusterAllReplicas('{}', {}.{}) FORMAT TSVRaw",
                    target.cluster, target.database, SCHEMA_MIGRATIONS_TABLE
                ))
                .await?;
            return Ok(parse_non_empty_lines(&text));
        }
    }

    let exists_sql = format!(
        "SELECT count() FROM system.tables WHERE database = '{}' AND name = '{}'",
        target.database, SCHEMA_MIGRATIONS_TABLE
    );
    let count = query_count(client, &exists_sql).await?;
    if count == 0 {
        return Ok(BTreeSet::new());
    }
    let text = client
        .execute_on_server(&format!(
            "SELECT DISTINCT name FROM {}.{} FORMAT TSVRaw",
            target.database, SCHEMA_MIGRATIONS_TABLE
        ))
        .await?;
    Ok(parse_non_empty_lines(&text))
}

fn parse_non_empty_lines(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Looks at the server: what `apply_clickhouse_baseline` would do.
///
/// On a multi-node cluster (or when connected to a server outside the cluster),
/// inspects every replica via `clusterAllReplicas(...)` so newly joined shards,
/// added replicas, or wiped disks still receive `CREATE ... IF NOT EXISTS ON CLUSTER`,
/// and missing columns, skip indexes, projections, and schema migrations are detected.
pub async fn plan_clickhouse_baseline(
    client: &ClickHouseClient,
    baseline: &ClickHouseBaseline,
    target: &ClusterTarget,
) -> Result<ClickHouseSchemaPlan, ClickHouseError> {
    let cluster_hosts = query_cluster_hosts(client, target).await?;
    let cluster_found = cluster_hosts.hosts > 0;
    let applicable_migrations = applicable_builtin_migrations(baseline);

    if !cluster_found || (cluster_hosts.hosts == 1 && cluster_hosts.is_local) {
        let database_exists = query_count(
            client,
            &format!(
                "SELECT count() FROM system.databases WHERE name = '{}'",
                target.database
            ),
        )
        .await?
            > 0;
        let existing = existing_columns(client, target).await?;
        let missing = baseline
            .objects
            .iter()
            .filter(|object| !existing.contains_key(&object.name))
            .map(|object| object.name.clone())
            .collect();
        let missing_idx = match existing_skip_indexes(client, target).await {
            Ok(existing_idx) => missing_indexes(baseline, &existing, &existing_idx),
            Err(_) => BTreeMap::new(),
        };
        let missing_proj = match existing_projections(client, target).await {
            Ok(existing_proj) => missing_projections(baseline, &existing, &existing_proj),
            Err(_) => BTreeMap::new(),
        };
        let pending_migrations = if database_exists {
            plan_clickhouse_migrations(client, target, &applicable_migrations)
                .await
                .unwrap_or_else(|_| {
                    applicable_migrations
                        .iter()
                        .map(|m| m.name.to_string())
                        .collect()
                })
        } else {
            applicable_migrations
                .iter()
                .map(|m| m.name.to_string())
                .collect()
        };
        return Ok(ClickHouseSchemaPlan {
            cluster_found,
            database_exists,
            missing,
            missing_columns: missing_columns(baseline, &existing),
            missing_indexes: missing_idx,
            missing_projections: missing_proj,
            pending_migrations,
        });
    }

    match inspect_cluster_state(client, target).await {
        Ok(state) => {
            let missing = baseline
                .objects
                .iter()
                .filter(|object| {
                    state
                        .table_host_counts
                        .get(&object.name)
                        .copied()
                        .unwrap_or(0)
                        < cluster_hosts.hosts
                })
                .map(|object| object.name.clone())
                .collect();
            let missing_cols = missing_columns_across_cluster(
                baseline,
                &state.table_host_counts,
                &state.column_host_counts,
            );
            let missing_idx = missing_indexes_across_cluster(
                baseline,
                &state.table_host_counts,
                &state.index_host_counts,
                state.inspected_indexes,
            );
            let missing_proj = missing_projections_across_cluster(
                baseline,
                &state.table_host_counts,
                &state.projection_host_counts,
                state.inspected_projections,
            );
            let pending_migrations = if state.database_hosts > 0 {
                plan_clickhouse_migrations(client, target, &applicable_migrations)
                    .await
                    .unwrap_or_else(|_| {
                        applicable_migrations
                            .iter()
                            .map(|m| m.name.to_string())
                            .collect()
                    })
            } else {
                applicable_migrations
                    .iter()
                    .map(|m| m.name.to_string())
                    .collect()
            };
            Ok(ClickHouseSchemaPlan {
                cluster_found: true,
                database_exists: state.database_hosts >= cluster_hosts.hosts,
                missing,
                missing_columns: missing_cols,
                missing_indexes: missing_idx,
                missing_projections: missing_proj,
                pending_migrations,
            })
        }
        Err(err) => {
            tracing::warn!(
                cluster = %target.cluster,
                database = %target.database,
                hosts = cluster_hosts.hosts,
                error = %err,
                "Could not inspect every ClickHouse replica via clusterAllReplicas; falling back to issuing idempotent CREATE ... IF NOT EXISTS ON CLUSTER for every baseline object"
            );
            let local_existing = existing_columns(client, target).await.unwrap_or_default();
            let pending_migrations = applicable_migrations
                .iter()
                .map(|m| m.name.to_string())
                .collect();
            Ok(ClickHouseSchemaPlan {
                cluster_found: true,
                database_exists: false,
                missing: baseline.objects.iter().map(|o| o.name.clone()).collect(),
                missing_columns: missing_columns(baseline, &local_existing),
                missing_indexes: BTreeMap::new(),
                missing_projections: BTreeMap::new(),
                pending_migrations,
            })
        }
    }
}

/// Creates the database and every table and materialized view of `baseline`
/// that is not there yet on every host of the cluster, reconciles any missing
/// columns, skip indexes, and projections on existing tables via `ALTER TABLE ... ON CLUSTER`,
/// and runs applicable built-in versioned ClickHouse migrations.
pub async fn apply_clickhouse_baseline(
    client: &ClickHouseClient,
    baseline: &ClickHouseBaseline,
    target: &ClusterTarget,
) -> Result<ClickHouseSchemaReport, ClickHouseError> {
    let plan = plan_clickhouse_baseline(client, baseline, target).await?;
    if !plan.cluster_found {
        return Err(ClickHouseError::Schema(format!(
            "ClickHouse has no cluster named '{}' (CLICKHOUSE_CLUSTER_NAME). OneUptime creates its tables on a cluster: the ClickHouse it ships runs the one-node cluster of Clickhouse/config.d/cluster.xml, and one you run yourself needs a cluster of that name in its remote_servers, with Keeper",
            target.cluster
        )));
    }
    if !plan.database_exists {
        client
            .execute_on_server(&format!(
                "CREATE DATABASE IF NOT EXISTS {} ON CLUSTER '{}'",
                target.database, target.cluster
            ))
            .await?;
    }

    // Pre-cluster upgrade bridge (matching Node's AnalyticsTableManagement.reconcileDistributedTable):
    // if an existing table with the name of a baseline Distributed table is still a legacy
    // non-Distributed single-node table, rename it to `<Table>_preclustered` so the fresh
    // `<Table>Local` + `Distributed <Table>` pair can be created cleanly.
    let mut force_create: BTreeSet<String> = BTreeSet::new();
    if plan.database_exists {
        let engines = existing_table_engines(client, target)
            .await
            .unwrap_or_default();
        for object in baseline.objects.iter().filter(|o| o.is_distributed()) {
            let Some(engine) = engines.get(&object.name) else {
                continue;
            };
            if engine == "Distributed" {
                continue;
            }
            let backup_name = format!("{}_preclustered", object.name);
            if engines.contains_key(&backup_name) {
                return Err(ClickHouseError::Schema(format!(
                    "cannot rename legacy non-Distributed table {}.{} to {}.{}: backup table {} already exists. Inspect and drop or move {} before retrying migration.",
                    target.database,
                    object.name,
                    target.database,
                    backup_name,
                    backup_name,
                    backup_name
                )));
            }
            let rename_sql = format!(
                "RENAME TABLE {}.{} TO {}.{} ON CLUSTER '{}'",
                target.database, object.name, target.database, backup_name, target.cluster
            );
            client.execute_on_server(&rename_sql).await.map_err(|err| {
                ClickHouseError::Schema(format!(
                    "renaming legacy pre-clustered table {} to {} failed: {err}",
                    object.name, backup_name
                ))
            })?;
            force_create.insert(object.name.clone());
        }
    }

    let mut created = Vec::new();
    for object in baseline
        .objects
        .iter()
        .filter(|object| plan.missing.contains(&object.name) || force_create.contains(&object.name))
    {
        client
            .execute_on_server(&target.render(object))
            .await
            .map_err(|err| {
                ClickHouseError::Schema(format!("creating {} failed: {err}", object.name))
            })?;
        created.push(object.name.clone());
    }

    // Reconcile missing columns on existing tables (`ALTER TABLE ... ADD COLUMN IF NOT EXISTS`)
    // first so every source and target table has all baseline columns before any stale
    // `TO`-backed materialized view is recreated.
    let objects_by_name: BTreeMap<&str, &BaselineObject> = baseline
        .objects
        .iter()
        .map(|o| (o.name.as_str(), o))
        .collect();
    let mut added_columns: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unfixable_columns: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut views_to_recreate: Vec<(&BaselineObject, Vec<String>)> = Vec::new();
    for (table_name, missing_cols) in &plan.missing_columns {
        if force_create.contains(table_name) {
            continue;
        }
        let Some(object) = objects_by_name.get(table_name.as_str()).copied() else {
            continue;
        };
        if object.kind == ObjectKind::MaterializedView {
            if object.uses_explicit_to_table() {
                views_to_recreate.push((object, missing_cols.clone()));
            } else {
                unfixable_columns.insert(table_name.clone(), missing_cols.clone());
            }
            continue;
        }
        if object.kind != ObjectKind::Table {
            unfixable_columns.insert(table_name.clone(), missing_cols.clone());
            continue;
        }
        let col_defs: BTreeMap<&str, &BaselineColumnDef> = object
            .column_definitions
            .iter()
            .map(|c| (c.name.as_str(), c))
            .collect();
        for col_name in missing_cols {
            let Some(col_def) = col_defs.get(col_name.as_str()).copied() else {
                unfixable_columns
                    .entry(table_name.clone())
                    .or_default()
                    .push(col_name.clone());
                continue;
            };
            let ddl = target.render_add_column(table_name, col_def);
            client.execute_on_server(&ddl).await.map_err(|err| {
                ClickHouseError::Schema(format!(
                    "adding missing column {table_name}.{col_name} failed: {err}"
                ))
            })?;
            added_columns
                .entry(table_name.clone())
                .or_default()
                .push(col_name.clone());
        }
    }
    for (view_obj, missing_cols) in views_to_recreate {
        let drop_sql = format!(
            "DROP VIEW IF EXISTS {}.{} ON CLUSTER '{}' SYNC",
            target.database, view_obj.name, target.cluster
        );
        client.execute_on_server(&drop_sql).await.map_err(|err| {
            ClickHouseError::Schema(format!(
                "dropping stale materialized view {} failed: {err}",
                view_obj.name
            ))
        })?;
        client
            .execute_on_server(&target.render(view_obj))
            .await
            .map_err(|err| {
                ClickHouseError::Schema(format!(
                    "recreating materialized view {} failed: {err}",
                    view_obj.name
                ))
            })?;
        added_columns.insert(view_obj.name.clone(), missing_cols);
    }
    if !unfixable_columns.is_empty() {
        return Err(behind(&unfixable_columns));
    }

    // Reconcile missing skip indexes on existing storage tables.
    let mut added_indexes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (table_name, missing_idx) in &plan.missing_indexes {
        let Some(object) = objects_by_name.get(table_name.as_str()).copied() else {
            continue;
        };
        if !object.is_storage_table() {
            continue;
        }
        let idx_defs: BTreeMap<&str, &BaselineSkipIndex> = object
            .skip_indexes
            .iter()
            .map(|i| (i.name.as_str(), i))
            .collect();
        for idx_name in missing_idx {
            let Some(idx_def) = idx_defs.get(idx_name.as_str()).copied() else {
                continue;
            };
            let ddl = target.render_add_index(table_name, idx_def);
            client.execute_on_server(&ddl).await.map_err(|err| {
                ClickHouseError::Schema(format!(
                    "adding missing skip index {table_name}.{idx_name} failed: {err}"
                ))
            })?;
            added_indexes
                .entry(table_name.clone())
                .or_default()
                .push(idx_name.clone());
        }
    }

    // Reconcile missing projections on existing storage tables.
    let mut added_projections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (table_name, missing_proj) in &plan.missing_projections {
        let Some(object) = objects_by_name.get(table_name.as_str()).copied() else {
            continue;
        };
        if !object.is_storage_table() {
            continue;
        }
        let proj_defs: BTreeMap<&str, &BaselineProjection> = object
            .projections
            .iter()
            .map(|p| (p.name.as_str(), p))
            .collect();
        for proj_name in missing_proj {
            let Some(proj_def) = proj_defs.get(proj_name.as_str()).copied() else {
                continue;
            };
            let ddl = target.render_add_projection(table_name, proj_def);
            client.execute_on_server(&ddl).await.map_err(|err| {
                ClickHouseError::Schema(format!(
                    "adding missing projection {table_name}.{proj_name} failed: {err}"
                ))
            })?;
            added_projections
                .entry(table_name.clone())
                .or_default()
                .push(proj_name.clone());
        }
    }

    // Apply applicable built-in versioned ClickHouse migrations.
    let applicable_migrations = applicable_builtin_migrations(baseline);
    let applied_migrations =
        apply_clickhouse_migrations(client, target, &applicable_migrations).await?;

    Ok(ClickHouseSchemaReport {
        database_created: !plan.database_exists,
        existing: baseline.objects.len() - created.len(),
        created,
        added_columns,
        added_indexes,
        added_projections,
        applied_migrations,
    })
}

async fn existing_table_engines(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<BTreeMap<String, String>, ClickHouseError> {
    let text = client
        .execute_on_server(&format!(
            "SELECT name, engine FROM system.tables WHERE database = '{}' FORMAT TSVRaw",
            target.database
        ))
        .await?;
    let mut engines = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((name, engine)) = trimmed.split_once('\t') {
            engines.insert(name.trim().to_string(), engine.trim().to_string());
        }
    }
    Ok(engines)
}

fn behind(missing_columns: &BTreeMap<String, Vec<String>>) -> ClickHouseError {
    let tables = missing_columns
        .iter()
        .map(|(table, columns)| format!("{table} ({})", columns.join(", ")))
        .collect::<Vec<_>>()
        .join("; ");
    ClickHouseError::Schema(format!(
        "ClickHouse was last migrated by an older OneUptime release: these objects lack columns this release reads and cannot be altered in place: {tables}"
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClusterHosts {
    hosts: u64,
    is_local: bool,
}

#[derive(Debug, Default)]
struct ClusterSchemaState {
    database_hosts: u64,
    table_host_counts: BTreeMap<String, u64>,
    column_host_counts: BTreeMap<(String, String), u64>,
    index_host_counts: BTreeMap<(String, String), u64>,
    projection_host_counts: BTreeMap<(String, String), u64>,
    inspected_indexes: bool,
    inspected_projections: bool,
}

async fn query_cluster_hosts(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<ClusterHosts, ClickHouseError> {
    let text = client
        .execute_on_server(&format!(
            "SELECT uniqExact(host_name, port), max(is_local) FROM system.clusters WHERE cluster = '{}' FORMAT TSVRaw",
            target.cluster
        ))
        .await?;
    parse_cluster_hosts(&text)
}

fn parse_cluster_hosts(text: &str) -> Result<ClusterHosts, ClickHouseError> {
    let line = text.trim();
    let (hosts_str, is_local_str) = line.split_once('\t').ok_or_else(|| {
        ClickHouseError::Protocol(format!("expected cluster host summary, got {text:?}"))
    })?;
    let hosts = hosts_str.trim().parse::<u64>().map_err(|_| {
        ClickHouseError::Protocol(format!("expected cluster host count, got {text:?}"))
    })?;
    let is_local = is_local_str.trim().parse::<u64>().map_err(|_| {
        ClickHouseError::Protocol(format!("expected cluster is_local flag, got {text:?}"))
    })? == 1;
    Ok(ClusterHosts { hosts, is_local })
}

async fn inspect_cluster_state(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<ClusterSchemaState, ClickHouseError> {
    let database_hosts = query_count(
        client,
        &format!(
            "SELECT count() FROM clusterAllReplicas('{}', system.databases) WHERE name = '{}' FORMAT TSVRaw",
            target.cluster, target.database
        ),
    )
    .await?;

    let tables_text = client
        .execute_on_server(&format!(
            "SELECT name, count() FROM clusterAllReplicas('{}', system.tables) \
             WHERE database = '{}' GROUP BY name FORMAT TSVRaw",
            target.cluster, target.database
        ))
        .await?;
    let table_host_counts = parse_name_counts(&tables_text)?;

    let columns_text = client
        .execute_on_server(&format!(
            "SELECT table, name, count() FROM clusterAllReplicas('{}', system.columns) \
             WHERE database = '{}' GROUP BY table, name FORMAT TSVRaw",
            target.cluster, target.database
        ))
        .await?;
    let column_host_counts = parse_table_column_counts(&columns_text)?;

    let (index_host_counts, inspected_indexes) = match client
        .execute_on_server(&format!(
            "SELECT table, name, count() FROM clusterAllReplicas('{}', system.data_skipping_indices) \
             WHERE database = '{}' GROUP BY table, name FORMAT TSVRaw",
            target.cluster, target.database
        ))
        .await
    {
        Ok(text) => (
            parse_table_column_counts(&text).unwrap_or_default(),
            !text.trim().is_empty() || !table_host_counts.is_empty(),
        ),
        Err(_) => (BTreeMap::new(), false),
    };

    let (projection_host_counts, inspected_projections) = match client
        .execute_on_server(&format!(
            "SELECT table, name, count() FROM clusterAllReplicas('{}', system.projections) \
             WHERE database = '{}' GROUP BY table, name FORMAT TSVRaw",
            target.cluster, target.database
        ))
        .await
    {
        Ok(text) => (
            parse_table_column_counts(&text).unwrap_or_default(),
            !text.trim().is_empty() || !table_host_counts.is_empty(),
        ),
        Err(err) if is_unknown_projections_table_error(&err) => {
            match inspect_cluster_projections_from_ddl(client, target).await {
                Ok(counts) => (counts, true),
                Err(_) => (BTreeMap::new(), false),
            }
        }
        Err(_) => (BTreeMap::new(), false),
    };

    Ok(ClusterSchemaState {
        database_hosts,
        table_host_counts,
        column_host_counts,
        index_host_counts,
        projection_host_counts,
        inspected_indexes,
        inspected_projections,
    })
}

fn parse_name_counts(text: &str) -> Result<BTreeMap<String, u64>, ClickHouseError> {
    let mut out = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (name, count_str) = line.split_once('\t').ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected table host count row, got {line:?}"))
        })?;
        let count = parse_count(count_str)?;
        out.insert(name.to_string(), count);
    }
    Ok(out)
}

fn parse_table_column_counts(
    text: &str,
) -> Result<BTreeMap<(String, String), u64>, ClickHouseError> {
    let mut out = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut fields = line.split('\t');
        let table = fields.next().ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected column host count row, got {line:?}"))
        })?;
        let column = fields.next().ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected column host count row, got {line:?}"))
        })?;
        let count_str = fields.next().ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected column host count row, got {line:?}"))
        })?;
        let count = parse_count(count_str)?;
        out.insert((table.to_string(), column.to_string()), count);
    }
    Ok(out)
}

fn missing_columns_across_cluster(
    baseline: &ClickHouseBaseline,
    table_host_counts: &BTreeMap<String, u64>,
    column_host_counts: &BTreeMap<(String, String), u64>,
) -> BTreeMap<String, Vec<String>> {
    baseline
        .objects
        .iter()
        .filter_map(|object| {
            let table_hosts = table_host_counts.get(&object.name).copied().unwrap_or(0);
            if table_hosts == 0 {
                return None;
            }
            let missing: Vec<String> = object
                .columns
                .iter()
                .filter(|column| {
                    column_host_counts
                        .get(&(object.name.clone(), (*column).clone()))
                        .copied()
                        .unwrap_or(0)
                        < table_hosts
                })
                .cloned()
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

async fn query_count(client: &ClickHouseClient, sql: &str) -> Result<u64, ClickHouseError> {
    parse_count(&client.execute_on_server(sql).await?)
}

fn parse_count(text: &str) -> Result<u64, ClickHouseError> {
    text.trim()
        .parse()
        .map_err(|_| ClickHouseError::Protocol(format!("expected a count, got {text:?}")))
}

/// The columns of every table and view in the target database.
async fn existing_columns(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<BTreeMap<String, BTreeSet<String>>, ClickHouseError> {
    let text = client
        .execute_on_server(&format!(
            "SELECT t.name, c.name FROM system.tables AS t \
             LEFT JOIN system.columns AS c ON c.database = t.database AND c.table = t.name \
             WHERE t.database = '{}' FORMAT TSVRaw",
            target.database
        ))
        .await?;
    let mut tables: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let mut fields = line.split('\t');
        let table = fields.next().unwrap_or_default().to_string();
        let columns = tables.entry(table).or_default();
        columns.extend(fields.filter(|c| !c.is_empty()).map(str::to_string));
    }
    Ok(tables)
}

fn missing_indexes_across_cluster(
    baseline: &ClickHouseBaseline,
    table_host_counts: &BTreeMap<String, u64>,
    index_host_counts: &BTreeMap<(String, String), u64>,
    inspected: bool,
) -> BTreeMap<String, Vec<String>> {
    if !inspected {
        return BTreeMap::new();
    }
    baseline
        .objects
        .iter()
        .filter(|o| o.is_storage_table() && !o.skip_indexes.is_empty())
        .filter_map(|object| {
            let table_hosts = table_host_counts.get(&object.name).copied().unwrap_or(0);
            if table_hosts == 0 {
                return None;
            }
            let missing: Vec<String> = object
                .skip_indexes
                .iter()
                .filter(|idx| {
                    index_host_counts
                        .get(&(object.name.clone(), idx.name.clone()))
                        .copied()
                        .unwrap_or(0)
                        < table_hosts
                })
                .map(|idx| idx.name.clone())
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

fn missing_projections_across_cluster(
    baseline: &ClickHouseBaseline,
    table_host_counts: &BTreeMap<String, u64>,
    projection_host_counts: &BTreeMap<(String, String), u64>,
    inspected: bool,
) -> BTreeMap<String, Vec<String>> {
    if !inspected {
        return BTreeMap::new();
    }
    baseline
        .objects
        .iter()
        .filter(|o| o.is_storage_table() && !o.projections.is_empty())
        .filter_map(|object| {
            let table_hosts = table_host_counts.get(&object.name).copied().unwrap_or(0);
            if table_hosts == 0 {
                return None;
            }
            let missing: Vec<String> = object
                .projections
                .iter()
                .filter(|proj| {
                    projection_host_counts
                        .get(&(object.name.clone(), proj.name.clone()))
                        .copied()
                        .unwrap_or(0)
                        < table_hosts
                })
                .map(|proj| proj.name.clone())
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

async fn existing_skip_indexes(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<BTreeMap<String, BTreeSet<String>>, ClickHouseError> {
    let text = client
        .execute_on_server(&format!(
            "SELECT table, name FROM system.data_skipping_indices WHERE database = '{}' FORMAT TSVRaw",
            target.database
        ))
        .await?;
    Ok(parse_table_pair_set(&text))
}

#[derive(Deserialize)]
struct TableCreateQueryRow {
    name: String,
    create_table_query: String,
}

fn is_unknown_projections_table_error(err: &ClickHouseError) -> bool {
    let text = err.to_string();
    text.contains("UNKNOWN_TABLE")
        || text.contains("Code: 60")
        || (text.contains("system.projections") && text.contains("does not exist"))
}

fn skip_sql_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != b'`' && b == b'\\' {
            i += 2;
            continue;
        }
        if b == quote {
            if i + 1 < bytes.len() && bytes[i + 1] == quote {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// Extracts `PROJECTION <name> (` identifiers from a ClickHouse `CREATE TABLE`
/// statement, skipping single-, double-, and backtick-quoted strings. Used as
/// the ClickHouse 24.8 fallback when `system.projections` does not exist.
pub fn parse_projection_names_from_definition(definition: &str) -> Vec<String> {
    let bytes = definition.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut names = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            i = skip_sql_quoted(bytes, i, b);
            continue;
        }
        let at_word_start =
            i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if at_word_start
            && definition[i..].starts_with("PROJECTION")
            && i + 10 < len
            && bytes[i + 10].is_ascii_whitespace()
        {
            let mut j = i + 10;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len {
                let (name, after_name) = if bytes[j] == b'`' {
                    let end = skip_sql_quoted(bytes, j, b'`');
                    let raw = &definition[j + 1..end.saturating_sub(1)];
                    (raw.replace("``", "`"), end)
                } else if bytes[j].is_ascii_alphabetic() || bytes[j] == b'_' {
                    let start = j;
                    while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                        j += 1;
                    }
                    (definition[start..j].to_string(), j)
                } else {
                    (String::new(), j)
                };
                if !name.is_empty() {
                    let mut k = after_name;
                    while k < len && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < len && bytes[k] == b'(' {
                        names.push(name);
                    }
                    i = k;
                    continue;
                }
            }
        }
        i += 1;
    }
    names
}

async fn inspect_cluster_projections_from_ddl(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<BTreeMap<(String, String), u64>, ClickHouseError> {
    let text = client
        .execute_on_server(&format!(
            "SELECT name, create_table_query FROM clusterAllReplicas('{}', system.tables) \
             WHERE database = '{}' FORMAT JSONEachRow",
            target.cluster, target.database
        ))
        .await?;
    let mut counts: BTreeMap<(String, String), u64> = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let row: TableCreateQueryRow = serde_json::from_str(line).map_err(|err| {
            ClickHouseError::Protocol(format!(
                "expected table DDL JSONEachRow, got {line:?}: {err}"
            ))
        })?;
        let unique: BTreeSet<String> =
            parse_projection_names_from_definition(&row.create_table_query)
                .into_iter()
                .collect();
        for proj in unique {
            *counts.entry((row.name.clone(), proj)).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

async fn existing_projections(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<BTreeMap<String, BTreeSet<String>>, ClickHouseError> {
    match client
        .execute_on_server(&format!(
            "SELECT table, name FROM system.projections WHERE database = '{}' FORMAT TSVRaw",
            target.database
        ))
        .await
    {
        Ok(text) => Ok(parse_table_pair_set(&text)),
        Err(err) if is_unknown_projections_table_error(&err) => {
            let text = client
                .execute_on_server(&format!(
                    "SELECT name, create_table_query FROM system.tables \
                     WHERE database = '{}' FORMAT JSONEachRow",
                    target.database
                ))
                .await?;
            let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let row: TableCreateQueryRow = serde_json::from_str(line).map_err(|e| {
                    ClickHouseError::Protocol(format!(
                        "expected table DDL JSONEachRow, got {line:?}: {e}"
                    ))
                })?;
                let names = parse_projection_names_from_definition(&row.create_table_query);
                if !names.is_empty() {
                    out.entry(row.name).or_default().extend(names);
                }
            }
            Ok(out)
        }
        Err(err) => Err(err),
    }
}

fn parse_table_pair_set(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        if let Some((table, name)) = line.split_once('\t') {
            if !table.is_empty() && !name.is_empty() {
                out.entry(table.to_string())
                    .or_default()
                    .insert(name.to_string());
            }
        }
    }
    out
}

fn missing_indexes(
    baseline: &ClickHouseBaseline,
    existing_tables: &BTreeMap<String, BTreeSet<String>>,
    existing_idx: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    baseline
        .objects
        .iter()
        .filter(|o| o.is_storage_table() && !o.skip_indexes.is_empty())
        .filter_map(|object| {
            if !existing_tables.contains_key(&object.name) {
                return None;
            }
            let present = existing_idx.get(&object.name);
            let missing: Vec<String> = object
                .skip_indexes
                .iter()
                .filter(|idx| !present.is_some_and(|set| set.contains(&idx.name)))
                .map(|idx| idx.name.clone())
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

fn missing_projections(
    baseline: &ClickHouseBaseline,
    existing_tables: &BTreeMap<String, BTreeSet<String>>,
    existing_proj: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    baseline
        .objects
        .iter()
        .filter(|o| o.is_storage_table() && !o.projections.is_empty())
        .filter_map(|object| {
            if !existing_tables.contains_key(&object.name) {
                return None;
            }
            let present = existing_proj.get(&object.name);
            let missing: Vec<String> = object
                .projections
                .iter()
                .filter(|proj| !present.is_some_and(|set| set.contains(&proj.name)))
                .map(|proj| proj.name.clone())
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

fn missing_columns(
    baseline: &ClickHouseBaseline,
    existing: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    baseline
        .objects
        .iter()
        .filter_map(|object| {
            let columns = existing.get(&object.name)?;
            let missing: Vec<String> = object
                .columns
                .iter()
                .filter(|column| !columns.contains(*column))
                .cloned()
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClickHouseConfig;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const SAMPLE: &str = "-- a header\n\n-- ou:statement EventsLocal\nCREATE TABLE __OU_DATABASE__.EventsLocal\n(\n    `projectId` String,\n    `time` DateTime CODEC(Delta, ZSTD(1)),\n    INDEX idx_time time TYPE minmax GRANULARITY 1\n)\nENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\nORDER BY (projectId, time)\n\n-- ou:statement Events\nCREATE TABLE __OU_DATABASE__.Events\n(\n    `projectId` String,\n    `time` DateTime\n)\nENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'EventsLocal', cityHash64(projectId))\n\n-- ou:statement Events_mv\nCREATE MATERIALIZED VIEW __OU_DATABASE__.Events_mv TO __OU_DATABASE__.EventsLocal\n(\n    `projectId` String,\n    `time` DateTime\n)\nAS SELECT projectId, time\nFROM __OU_DATABASE__.EventsLocal\n";

    #[test]
    fn the_embedded_baseline_is_the_node_releases() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::embedded()?;
        assert!(std::ptr::eq(baseline, ClickHouseBaseline::embedded()?));
        assert_eq!(baseline.objects().len(), 81);
        let views = baseline
            .objects()
            .iter()
            .filter(|o| o.kind() == ObjectKind::MaterializedView)
            .count();
        assert_eq!(views, 11);
        // Storage tables first, the views last.
        let first_view = baseline
            .objects()
            .iter()
            .position(|o| o.kind() == ObjectKind::MaterializedView)
            .unwrap_or(0);
        assert!(baseline.objects()[first_view..]
            .iter()
            .all(|o| o.kind() == ObjectKind::MaterializedView));
        let log = baseline
            .objects()
            .iter()
            .find(|o| o.name() == "LogItemV3Local");
        assert!(
            log.is_some_and(|log| log.columns().iter().any(|c| c == "projectId")
                && log.statement().contains("ReplicatedMergeTree"))
        );
        Ok(())
    }

    #[test]
    fn statements_are_read_with_their_kind_and_columns() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let names: Vec<&str> = baseline.objects().iter().map(|o| o.name()).collect();
        assert_eq!(names, ["EventsLocal", "Events", "Events_mv"]);
        assert_eq!(baseline.objects()[0].kind(), ObjectKind::Table);
        assert_eq!(baseline.objects()[0].columns(), ["projectId", "time"]);
        assert_eq!(baseline.objects()[2].kind(), ObjectKind::MaterializedView);
        Ok(())
    }

    #[test]
    fn broken_baselines_are_refused() {
        let reason = |text: &str| {
            ClickHouseBaseline::parse(text)
                .err()
                .map(|err| err.to_string())
                .unwrap_or_default()
        };
        assert!(reason("-- nothing here").contains("creates nothing"));
        assert!(reason("-- ou:statement A\nCREATE TABLE __OU_DATABASE__.A\n(\n    `x` String\n)\n-- ou:statement A\nCREATE TABLE __OU_DATABASE__.A\n(\n    `x` String\n)").contains("A is created twice"));
        assert!(
            reason("-- ou:statement A\nCREATE TABLE __OU_DATABASE__.B\n(\n    `x` String\n)")
                .contains("does not create __OU_DATABASE__.A")
        );
        assert!(reason("-- ou:statement A\nDROP TABLE A").contains("does not create"));
        assert!(
            reason("-- ou:statement A\nCREATE TABLE __OU_DATABASE__.A\nAS other")
                .contains("A has no columns")
        );
    }

    #[test]
    fn targets_take_plain_names_only() -> Result<(), ClickHouseError> {
        let target = ClusterTarget::new(" oneuptime ", "cluster-1.a", Some("  "))?;
        assert_eq!(target.database(), "oneuptime");
        assert_eq!(target.cluster(), "cluster-1.a");
        assert!(matches!(
            ClusterTarget::new("one;drop", "oneuptime", None),
            Err(ClickHouseError::Schema(reason)) if reason.contains("CLICKHOUSE_DATABASE")
        ));
        assert!(matches!(
            ClusterTarget::new("oneuptime", "", None),
            Err(ClickHouseError::Schema(reason)) if reason.contains("CLICKHOUSE_CLUSTER_NAME")
        ));
        assert!(matches!(
            ClusterTarget::new("oneuptime", "a'b", None),
            Err(ClickHouseError::Schema(_))
        ));
        Ok(())
    }

    #[test]
    fn statements_are_rendered_for_the_target() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;
        let local = target.render(&baseline.objects()[0]);
        assert!(local.starts_with(
            "CREATE TABLE IF NOT EXISTS telemetry.EventsLocal ON CLUSTER 'prod'\n(\n"
        ));
        assert!(local.contains("'/clickhouse/tables/{uuid}/{shard}'"));
        let distributed = target.render(&baseline.objects()[1]);
        assert!(distributed.ends_with(
            "ENGINE = Distributed('prod', 'telemetry', 'EventsLocal', cityHash64(projectId))"
        ));
        let view = target.render(&baseline.objects()[2]);
        assert!(view.starts_with(
            "CREATE MATERIALIZED VIEW IF NOT EXISTS telemetry.Events_mv ON CLUSTER 'prod' TO telemetry.EventsLocal\n"
        ));
        assert!(!view.contains(DATABASE_PLACEHOLDER));

        // CLICKHOUSE_SHARDING_KEY replaces every table's own key.
        let sharded = ClusterTarget::new("telemetry", "prod", Some("rand()"))?;
        assert!(sharded
            .render(&baseline.objects()[1])
            .ends_with("ENGINE = Distributed('prod', 'telemetry', 'EventsLocal', rand())"));
        assert_eq!(
            sharded.render(&baseline.objects()[0]),
            target.render(&baseline.objects()[0])
        );
        Ok(())
    }

    #[test]
    fn a_malformed_distributed_engine_is_left_alone() {
        assert_eq!(
            with_sharding_key("ENGINE = Distributed(cluster)\nORDER BY x", "k"),
            "ENGINE = Distributed(cluster)\nORDER BY x"
        );
    }

    #[test]
    fn counts_are_read_from_the_answer() {
        assert!(matches!(parse_count("3\n"), Ok(3)));
        assert!(matches!(
            parse_count("Code: 60"),
            Err(ClickHouseError::Protocol(reason)) if reason.contains("expected a count")
        ));
    }

    #[test]
    fn missing_columns_are_named_per_table() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let mut existing = BTreeMap::new();
        existing.insert(
            "EventsLocal".to_string(),
            BTreeSet::from(["projectId".to_string()]),
        );
        existing.insert(
            "Events".to_string(),
            BTreeSet::from(["projectId".to_string(), "time".to_string()]),
        );
        let missing = missing_columns(&baseline, &existing);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing["EventsLocal"], ["time"]);
        let error = behind(&missing).to_string();
        assert!(error.contains("EventsLocal (time)"));
        assert!(error.contains("older OneUptime release"));
        Ok(())
    }

    #[test]
    fn reports_and_plans_serialize_in_camel_case() -> Result<(), serde_json::Error> {
        let report = ClickHouseSchemaReport {
            database_created: true,
            created: vec!["A".into()],
            existing: 2,
            added_columns: BTreeMap::new(),
            added_indexes: BTreeMap::new(),
            added_projections: BTreeMap::new(),
            applied_migrations: Vec::new(),
        };
        let value = serde_json::to_value(&report)?;
        assert_eq!(value["databaseCreated"], true);
        assert_eq!(
            serde_json::from_value::<ClickHouseSchemaReport>(value)?,
            report
        );
        let plan = ClickHouseSchemaPlan {
            cluster_found: true,
            database_exists: false,
            missing: vec!["A".into()],
            missing_columns: BTreeMap::new(),
            missing_indexes: BTreeMap::new(),
            missing_projections: BTreeMap::new(),
            pending_migrations: Vec::new(),
        };
        let value = serde_json::to_value(&plan)?;
        assert_eq!(value["clusterFound"], true);
        assert_eq!(serde_json::from_value::<ClickHouseSchemaPlan>(value)?, plan);
        assert_eq!(
            serde_json::to_value(ObjectKind::MaterializedView)?,
            "materializedView"
        );
        Ok(())
    }

    struct MockSchemaServer {
        client: ClickHouseClient,
        seen: Arc<Mutex<Vec<String>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    async fn spawn_mock_schema_server<F>(
        responder: F,
    ) -> Result<MockSchemaServer, Box<dyn std::error::Error>>
    where
        F: Fn(&str) -> (&'static str, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = Arc::clone(&seen);
        let responder = Arc::new(responder);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut content_len = 0usize;
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header_str = String::from_utf8_lossy(&raw[..pos]);
                        for line in header_str.lines() {
                            if let Some((_, v)) = line
                                .split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let body_start = pos + 4;
                        while raw.len() < body_start + content_len {
                            let Ok(m) = sock.read(&mut buf).await else {
                                break;
                            };
                            if m == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buf[..m]);
                        }
                        let end = (body_start + content_len).min(raw.len());
                        let sql = String::from_utf8_lossy(&raw[body_start..end]).into_owned();
                        seen_clone.lock().push(sql.clone());
                        let (status, body) = responder(&sql);
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });

        let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
        Ok(MockSchemaServer {
            client,
            seen,
            handle,
        })
    }

    #[tokio::test]
    async fn multi_node_cluster_with_new_shard_or_wiped_replica_recreates_missing_objects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;

        // 2-host cluster where Host 1 has the DB + all 3 objects, but Host 2 (new shard /
        // wiped replica) has none of them yet -> counts are 1 < 2.
        let mock = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)") {
                (
                    "200 OK",
                    "EventsLocal\t1\nEvents\t1\nEvents_mv\t1\n".to_string(),
                )
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\t1\nEventsLocal\ttime\t1\n\
                     Events\tprojectId\t1\nEvents\ttime\t1\n\
                     Events_mv\tprojectId\t1\nEvents_mv\ttime\t1\n"
                        .to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let plan = plan_clickhouse_baseline(&mock.client, &baseline, &target).await?;
        assert!(plan.cluster_found);
        assert!(
            !plan.database_exists,
            "database missing on Host 2 must require CREATE DATABASE ON CLUSTER"
        );
        assert_eq!(plan.missing, ["EventsLocal", "Events", "Events_mv"]);
        assert!(plan.missing_columns.is_empty());

        let report = apply_clickhouse_baseline(&mock.client, &baseline, &target).await?;
        assert!(report.database_created);
        assert_eq!(report.created, ["EventsLocal", "Events", "Events_mv"]);
        assert_eq!(report.existing, 0);

        let queries = mock.seen.lock().clone();
        assert!(queries
            .iter()
            .any(|q| q.contains("clusterAllReplicas('prod', system.tables)")));
        assert!(queries
            .iter()
            .any(|q| q == "CREATE DATABASE IF NOT EXISTS telemetry ON CLUSTER 'prod'"));
        assert!(queries.iter().any(|q| {
            q.starts_with("CREATE TABLE IF NOT EXISTS telemetry.EventsLocal ON CLUSTER 'prod'")
        }));
        assert!(queries.iter().any(|q| {
            q.starts_with(
                "CREATE MATERIALIZED VIEW IF NOT EXISTS telemetry.Events_mv ON CLUSTER 'prod'",
            )
        }));

        mock.handle.abort();
        Ok(())
    }

    #[tokio::test]
    async fn multi_node_cluster_creates_only_objects_lacking_on_some_replica_and_detects_column_skew(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;

        // Case 1: Host 2 lacks only Events_mv (count 1 < 2), everything else on both hosts.
        let mock = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)") {
                (
                    "200 OK",
                    "EventsLocal\t2\nEvents\t2\nEvents_mv\t1\n".to_string(),
                )
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\t2\nEventsLocal\ttime\t2\n\
                     Events\tprojectId\t2\nEvents\ttime\t2\n\
                     Events_mv\tprojectId\t1\nEvents_mv\ttime\t1\n"
                        .to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let report = apply_clickhouse_baseline(&mock.client, &baseline, &target).await?;
        assert!(!report.database_created);
        assert_eq!(report.created, ["Events_mv"]);
        assert_eq!(report.existing, 2);
        let ddl: Vec<String> = mock
            .seen
            .lock()
            .iter()
            .filter(|q| q.starts_with("CREATE "))
            .cloned()
            .collect();
        assert_eq!(ddl.len(), 1);
        assert!(ddl[0].contains("Events_mv ON CLUSTER 'prod'"));
        mock.handle.abort();

        // Case 2: Both hosts have Events, but one host is missing column `time`:
        // apply_clickhouse_baseline now reconciles it via ALTER TABLE ... ON CLUSTER ADD COLUMN IF NOT EXISTS.
        let mock2 = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)") {
                (
                    "200 OK",
                    "EventsLocal\t2\nEvents\t2\nEvents_mv\t2\n".to_string(),
                )
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\t2\nEventsLocal\ttime\t2\n\
                     Events\tprojectId\t2\nEvents\ttime\t1\n\
                     Events_mv\tprojectId\t2\nEvents_mv\ttime\t2\n"
                        .to_string(),
                )
            } else if sql.contains("system.data_skipping_indices") {
                ("200 OK", "EventsLocal\tidx_time\t2\n".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let plan = plan_clickhouse_baseline(&mock2.client, &baseline, &target).await?;
        assert!(plan.missing.is_empty());
        assert_eq!(plan.missing_columns["Events"], ["time"]);
        let healed_col = apply_clickhouse_baseline(&mock2.client, &baseline, &target).await?;
        assert_eq!(healed_col.added_columns["Events"], ["time"]);
        assert!(mock2.seen.lock().iter().any(|q| {
            q.starts_with(
                "ALTER TABLE telemetry.Events ON CLUSTER 'prod' ADD COLUMN IF NOT EXISTS `time` DateTime",
            )
        }));
        mock2.handle.abort();

        // Case 3: clusterAllReplicas fails (e.g. missing REMOTE grant) -> conservative fallback
        // still issues idempotent CREATE DATABASE/TABLE IF NOT EXISTS ON CLUSTER.
        let mock3 = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas(") {
                (
                    "403 Forbidden",
                    "Code: 497. DB::Exception: Not enough privileges (ACCESS_DENIED)".to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let report3 = apply_clickhouse_baseline(&mock3.client, &baseline, &target).await?;
        assert!(report3.database_created);
        assert_eq!(report3.created, ["EventsLocal", "Events", "Events_mv"]);
        mock3.handle.abort();

        // Case 4: Single-node local cluster queries local system.tables without clusterAllReplicas.
        let mock4 = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("FROM system.tables AS t") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\nEventsLocal\ttime\n\
                     Events\tprojectId\nEvents\ttime\n\
                     Events_mv\tprojectId\nEvents_mv\ttime\n"
                        .to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let plan4 = plan_clickhouse_baseline(&mock4.client, &baseline, &target).await?;
        assert!(plan4.cluster_found);
        assert!(plan4.database_exists);
        assert!(plan4.missing.is_empty());
        assert!(!mock4
            .seen
            .lock()
            .iter()
            .any(|q| q.contains("clusterAllReplicas(")));
        mock4.handle.abort();

        Ok(())
    }

    #[test]
    fn baseline_object_accessors_analytics_table_check_and_tsv_parsers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let with_proj = concat!(
            "-- ou:statement TLocal\n",
            "CREATE TABLE __OU_DATABASE__.TLocal\n",
            "(\n",
            "    `projectId` String,\n",
            "    `severity` LowCardinality(String),\n",
            "    INDEX idx_sev severity TYPE set(10) GRANULARITY 1,\n",
            "    PROJECTION proj_sev\n",
            "    (\n",
            "        SELECT projectId, severity, count()\n",
            "        GROUP BY projectId, severity\n",
            "    )\n",
            ")\n",
            "ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\n",
            "ORDER BY projectId\n",
        );
        let parsed = ClickHouseBaseline::parse(with_proj)?;
        let obj = &parsed.objects()[0];
        assert_eq!(obj.column_definitions().len(), 2);
        assert_eq!(obj.skip_indexes().len(), 1);
        assert_eq!(obj.skip_indexes()[0].name, "idx_sev");
        assert_eq!(obj.projections().len(), 1);
        assert_eq!(obj.projections()[0].name, "proj_sev");
        assert!(obj.is_storage_table());
        assert!(!obj.is_distributed());

        assert!(is_analytics_table("LogItemV3"));
        assert!(!is_analytics_table("LogItemV3Local"));
        assert!(!is_analytics_table("NonExistentTable"));
        assert!(!builtin_clickhouse_migrations().is_empty());

        assert!(parse_cluster_hosts("no-tab").is_err());
        assert!(parse_cluster_hosts("abc\t1").is_err());
        assert!(parse_cluster_hosts("2\tbad").is_err());
        assert!(parse_name_counts("no-tab").is_err());
        assert!(parse_table_column_counts("only_one").is_err());
        assert!(parse_table_column_counts("tbl\tcol_only").is_err());
        let pairs = parse_table_pair_set("A\tidx1\nA\tidx2\n\nno_tab\n");
        assert_eq!(pairs["A"].len(), 2);

        // Uninspected cluster indexes/projections and zero-host tables return empty maps.
        let empty = BTreeMap::new();
        let empty_pairs = BTreeMap::new();
        assert!(missing_indexes_across_cluster(&parsed, &empty, &empty_pairs, false).is_empty());
        assert!(
            missing_projections_across_cluster(&parsed, &empty, &empty_pairs, false).is_empty()
        );
        assert!(missing_indexes_across_cluster(&parsed, &empty, &empty_pairs, true).is_empty());
        assert!(missing_projections_across_cluster(&parsed, &empty, &empty_pairs, true).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn apply_baseline_reconciles_indexes_projections_migrations_and_refuses_invalid_states(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let with_proj_and_mv = concat!(
            "-- ou:statement TLocal\n",
            "CREATE TABLE __OU_DATABASE__.TLocal\n",
            "(\n",
            "    `projectId` String,\n",
            "    `severity` String,\n",
            "    INDEX idx_sev severity TYPE set(10) GRANULARITY 1,\n",
            "    PROJECTION proj_sev\n",
            "    (\n",
            "        SELECT projectId, severity, count()\n",
            "        GROUP BY projectId, severity\n",
            "    )\n",
            ")\n",
            "ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\n",
            "ORDER BY projectId\n\n",
            "-- ou:statement T_mv\n",
            "CREATE MATERIALIZED VIEW __OU_DATABASE__.T_mv TO __OU_DATABASE__.TLocal\n",
            "(\n",
            "    `projectId` String,\n",
            "    `severity` String\n",
            ")\n",
            "AS SELECT projectId, severity FROM __OU_DATABASE__.TLocal\n",
        );
        let baseline = ClickHouseBaseline::parse(with_proj_and_mv)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;

        // 1. Multi-node cluster missing skip index & projection -> reconciled via ALTER TABLE.
        let mock_reconcile = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)") {
                ("200 OK", "TLocal\t2\nT_mv\t2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "TLocal\tprojectId\t2\nTLocal\tseverity\t2\nT_mv\tprojectId\t2\nT_mv\tseverity\t2\n"
                        .to_string(),
                )
            } else if sql.contains("system.data_skipping_indices") {
                ("200 OK", "TLocal\tidx_sev\t1\n".to_string())
            } else if sql.contains("system.projections") {
                ("200 OK", "TLocal\tproj_sev\t1\n".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let report = apply_clickhouse_baseline(&mock_reconcile.client, &baseline, &target).await?;
        assert_eq!(report.added_indexes["TLocal"], ["idx_sev"]);
        assert_eq!(report.added_projections["TLocal"], ["proj_sev"]);
        mock_reconcile.handle.abort();

        // 2a. Missing column on a `TO`-backed MaterializedView is safely recreated
        // via DROP VIEW + CREATE MATERIALIZED VIEW without touching target table data.
        let mock_mv = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("FROM system.tables AS t") {
                (
                    "200 OK",
                    "TLocal\tprojectId\nTLocal\tseverity\nT_mv\tprojectId\n".to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let mv_report = apply_clickhouse_baseline(&mock_mv.client, &baseline, &target).await?;
        assert_eq!(mv_report.added_columns["T_mv"], ["severity"]);
        let mv_seen = mock_mv.seen.lock().clone();
        assert!(mv_seen
            .iter()
            .any(|q| { q == "DROP VIEW IF EXISTS telemetry.T_mv ON CLUSTER 'prod' SYNC" }));
        assert!(mv_seen.iter().any(|q| {
            q.starts_with("CREATE MATERIALIZED VIEW IF NOT EXISTS telemetry.T_mv ON CLUSTER 'prod'")
        }));
        mock_mv.handle.abort();

        // 2b. Missing column on a MaterializedView WITHOUT an explicit `TO` target
        // (implicit `.inner` storage) still refuses with `behind` to avoid data loss.
        let implicit_mv_sql = concat!(
            "-- ou:statement TLocal\n",
            "CREATE TABLE __OU_DATABASE__.TLocal\n",
            "(\n",
            "    `projectId` String,\n",
            "    `severity` String\n",
            ")\n",
            "ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\n",
            "ORDER BY projectId\n\n",
            "-- ou:statement T_implicit_mv\n",
            "CREATE MATERIALIZED VIEW __OU_DATABASE__.T_implicit_mv (\n",
            "    `projectId` String,\n",
            "    `severity` String\n",
            ")\n",
            "ENGINE = MergeTree\n",
            "ORDER BY projectId\n",
            "AS SELECT projectId, severity FROM __OU_DATABASE__.TLocal\n",
        );
        let implicit_baseline = ClickHouseBaseline::parse(implicit_mv_sql)?;
        let mock_implicit_mv = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("FROM system.tables AS t") {
                (
                    "200 OK",
                    "TLocal\tprojectId\nTLocal\tseverity\nT_implicit_mv\tprojectId\n".to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let implicit_err =
            apply_clickhouse_baseline(&mock_implicit_mv.client, &implicit_baseline, &target).await;
        assert!(
            matches!(implicit_err, Err(ClickHouseError::Schema(ref m)) if m.contains("T_implicit_mv"))
        );
        mock_implicit_mv.handle.abort();

        // 2c. Legacy non-Distributed table matching a Distributed baseline object
        // is renamed to `<Table>_preclustered` before creating the Distributed wrapper.
        let sample_baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let mock_precluster = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("SELECT name, engine FROM system.tables") {
                ("200 OK", "Events\tMergeTree\n".to_string())
            } else if sql.contains("FROM system.tables AS t") {
                ("200 OK", "Events\tprojectId\nEvents\ttime\n".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let precluster_report =
            apply_clickhouse_baseline(&mock_precluster.client, &sample_baseline, &target).await?;
        assert!(precluster_report.created.contains(&"Events".to_string()));
        assert!(mock_precluster.seen.lock().iter().any(|q| {
            q == "RENAME TABLE telemetry.Events TO telemetry.Events_preclustered ON CLUSTER 'prod'"
        }));
        mock_precluster.handle.abort();

        // 3. Missing cluster refuses apply cleanly.
        let mock_no_cluster = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "0\t0\n".to_string())
            } else {
                ("200 OK", "0\n".to_string())
            }
        })
        .await?;
        assert!(matches!(
            apply_clickhouse_baseline(&mock_no_cluster.client, &baseline, &target).await,
            Err(ClickHouseError::Schema(ref m)) if m.contains("no cluster named")
        ));
        mock_no_cluster.handle.abort();

        // 4. Cluster index/projection inspection errors fall back cleanly without failing plan.
        let mock_partial_err = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "0\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)")
                || sql.contains("clusterAllReplicas('prod', system.columns)")
            {
                ("200 OK", String::new())
            } else if sql.contains("system.data_skipping_indices")
                || sql.contains("system.projections")
            {
                ("500 Internal Server Error", "disabled".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_err_idx =
            plan_clickhouse_baseline(&mock_partial_err.client, &baseline, &target).await?;
        assert!(plan_err_idx.missing_indexes.is_empty());
        assert!(plan_err_idx.missing_projections.is_empty());
        mock_partial_err.handle.abort();

        // 5. Migrations: empty slice, apply, skip already-applied, and error paths.
        let custom = [ClickHouseSchemaMigration {
            name: "m_001",
            description: "test migration",
            required_tables: &["TLocal"],
            statements: &[
                "ALTER TABLE __OU_DATABASE__.TLocal ON CLUSTER '__OU_CLUSTER__' COMMENT TABLE 'ok'",
            ],
        }];
        let mock_mig = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.tables WHERE database") {
                ("200 OK", "0\n".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        assert!(plan_clickhouse_migrations(&mock_mig.client, &target, &[])
            .await?
            .is_empty());
        assert!(apply_clickhouse_migrations(&mock_mig.client, &target, &[])
            .await?
            .is_empty());
        let pending = plan_clickhouse_migrations(&mock_mig.client, &target, &custom).await?;
        assert_eq!(pending, ["m_001"]);
        let applied = apply_clickhouse_migrations(&mock_mig.client, &target, &custom).await?;
        assert_eq!(applied, ["m_001"]);
        mock_mig.handle.abort();

        // Migration failure on CREATE TABLE / statement / INSERT surfaces Schema error.
        for fail_needle in ["CREATE TABLE IF NOT EXISTS", "COMMENT TABLE", "INSERT INTO"] {
            let mock_fail = spawn_mock_schema_server(move |sql| {
                if sql.contains(fail_needle) {
                    ("500 Internal Server Error", "boom".to_string())
                } else if sql.contains("FROM system.tables WHERE database") {
                    ("200 OK", "0\n".to_string())
                } else {
                    ("200 OK", String::new())
                }
            })
            .await?;
            assert!(matches!(
                apply_clickhouse_migrations(&mock_fail.client, &target, &custom).await,
                Err(ClickHouseError::Schema(_))
            ));
            mock_fail.handle.abort();
        }

        // ALTER TABLE failure on column, index, and projection surfaces Schema error.
        for (fail_ddl, mock_cols, mock_idx, mock_proj) in [
            (
                "ADD COLUMN",
                "TLocal\tprojectId\n",
                "TLocal\tidx_sev\n",
                "TLocal\tproj_sev\n",
            ),
            (
                "ADD INDEX",
                "TLocal\tprojectId\nTLocal\tseverity\n",
                "",
                "TLocal\tproj_sev\n",
            ),
            (
                "ADD PROJECTION",
                "TLocal\tprojectId\nTLocal\tseverity\n",
                "TLocal\tidx_sev\n",
                "",
            ),
        ] {
            let mock_alt_fail = spawn_mock_schema_server(move |sql| {
                if sql.contains(fail_ddl) {
                    ("500 Internal Server Error", "alter failed".to_string())
                } else if sql.contains("FROM system.clusters") {
                    ("200 OK", "1\t1\n".to_string())
                } else if sql.contains("FROM system.databases") {
                    ("200 OK", "1\n".to_string())
                } else if sql.contains("FROM system.tables AS t") {
                    (
                        "200 OK",
                        format!("{mock_cols}T_mv\tprojectId\nT_mv\tseverity\n"),
                    )
                } else if sql.contains("system.data_skipping_indices") {
                    ("200 OK", mock_idx.to_string())
                } else if sql.contains("system.projections") {
                    ("200 OK", mock_proj.to_string())
                } else {
                    ("200 OK", String::new())
                }
            })
            .await?;
            assert!(matches!(
                apply_clickhouse_baseline(&mock_alt_fail.client, &baseline, &target).await,
                Err(ClickHouseError::Schema(_))
            ));
            mock_alt_fail.handle.abort();
        }

        // Baseline containing LogItemV3Local exercises built-in migration planning fallbacks
        // (single-node migration lookup error, cluster migration lookup error, and clusterAllReplicas error).
        let with_log_table = concat!(
            "-- ou:statement LogItemV3Local\n",
            "CREATE TABLE __OU_DATABASE__.LogItemV3Local\n",
            "(\n",
            "    `projectId` String\n",
            ")\n",
            "ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\n",
            "ORDER BY projectId\n",
        );
        let log_baseline = ClickHouseBaseline::parse(with_log_table)?;
        let mock_mig_err = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases")
                || sql.contains("FROM system.tables WHERE database")
            {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("SELECT DISTINCT name FROM") {
                ("500 Internal Server Error", "mig read failed".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_mig_err =
            plan_clickhouse_baseline(&mock_mig_err.client, &log_baseline, &target).await?;
        assert_eq!(plan_mig_err.pending_migrations.len(), 1);
        mock_mig_err.handle.abort();

        let mock_cluster_mig_err = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)")
                || (sql.contains("clusterAllReplicas('prod', system.tables)")
                    && sql.contains("ou_ch_schema_migrations"))
            {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("SELECT DISTINCT name FROM") {
                ("500 Internal Server Error", "mig read failed".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_cm_err =
            plan_clickhouse_baseline(&mock_cluster_mig_err.client, &log_baseline, &target).await?;
        assert_eq!(plan_cm_err.pending_migrations.len(), 1);
        mock_cluster_mig_err.handle.abort();

        let mock_cluster_zero_db = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "0\n".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_zero_db =
            plan_clickhouse_baseline(&mock_cluster_zero_db.client, &log_baseline, &target).await?;
        assert_eq!(plan_zero_db.pending_migrations.len(), 1);
        mock_cluster_zero_db.handle.abort();

        let mock_cluster_denied = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas(") {
                ("403 Forbidden", "denied".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_denied =
            plan_clickhouse_baseline(&mock_cluster_denied.client, &log_baseline, &target).await?;
        assert_eq!(plan_denied.pending_migrations.len(), 1);
        mock_cluster_denied.handle.abort();

        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_24_8_projections_multishard_migrations_system_tables_err_and_preclustered_collision(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let with_proj = concat!(
            "-- ou:statement TLocal\n",
            "CREATE TABLE __OU_DATABASE__.TLocal\n",
            "(\n",
            "    `projectId` String,\n",
            "    `severity` String,\n",
            "    PROJECTION proj_sev\n",
            "    (\n",
            "        SELECT projectId, severity, count()\n",
            "        GROUP BY projectId, severity\n",
            "    ),\n",
            "    PROJECTION proj_other\n",
            "    (\n",
            "        SELECT projectId, count()\n",
            "        GROUP BY projectId\n",
            "    )\n",
            ")\n",
            "ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\n",
            "ORDER BY projectId\n",
        );
        let baseline = ClickHouseBaseline::parse(with_proj)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;

        // 1. ClickHouse 24.8 single-node: system.projections returns Code: 60 UNKNOWN_TABLE ->
        // falls back to system.tables.create_table_query so existing proj_sev is NOT re-added
        // while missing proj_other IS detected!
        let ddl_with_one_proj = serde_json::json!({
            "name": "TLocal",
            "create_table_query": "CREATE TABLE telemetry.TLocal (`projectId` String, `severity` String, PROJECTION `proj_sev` (SELECT projectId, severity, count() GROUP BY projectId, severity)) ENGINE = ReplicatedMergeTree ORDER BY projectId"
        })
        .to_string();
        let mock_ch24_single = spawn_mock_schema_server(move |sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("FROM system.tables AS t") {
                ("200 OK", "TLocal\tprojectId\nTLocal\tseverity\n".to_string())
            } else if sql.contains("FROM system.projections") {
                (
                    "404 Not Found",
                    "Code: 60. DB::Exception: Table system.projections does not exist. (UNKNOWN_TABLE)".to_string(),
                )
            } else if sql.contains("SELECT name, create_table_query FROM system.tables") {
                ("200 OK", format!("{ddl_with_one_proj}\n"))
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_24 =
            plan_clickhouse_baseline(&mock_ch24_single.client, &baseline, &target).await?;
        assert_eq!(plan_24.missing_projections["TLocal"], ["proj_other"]);
        mock_ch24_single.handle.abort();

        // 2. ClickHouse 24.8 multi-node cluster: clusterAllReplicas(..., system.projections) returns
        // Code: 60 -> falls back to clusterAllReplicas(..., system.tables) create_table_query and
        // detects replica skew (proj_sev on 2/2 nodes, proj_other on 1/2 nodes -> only proj_other missing!).
        let ddl_node1 = serde_json::json!({
            "name": "TLocal",
            "create_table_query": "CREATE TABLE telemetry.TLocal (`projectId` String, `severity` String, PROJECTION proj_sev (SELECT 1), PROJECTION proj_other (SELECT 2)) ENGINE = ReplicatedMergeTree ORDER BY projectId"
        })
        .to_string();
        let ddl_node2 = serde_json::json!({
            "name": "TLocal",
            "create_table_query": "CREATE TABLE telemetry.TLocal (`projectId` String, `severity` String, PROJECTION proj_sev (SELECT 1)) ENGINE = ReplicatedMergeTree ORDER BY projectId"
        })
        .to_string();
        let mock_ch24_cluster = spawn_mock_schema_server(move |sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("SELECT name, count() FROM clusterAllReplicas('prod', system.tables)") {
                ("200 OK", "TLocal\t2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "TLocal\tprojectId\t2\nTLocal\tseverity\t2\n".to_string(),
                )
            } else if sql.contains("clusterAllReplicas('prod', system.projections)") {
                (
                    "404 Not Found",
                    "Code: 60. DB::Exception: Table system.projections does not exist. (UNKNOWN_TABLE)".to_string(),
                )
            } else if sql.contains("SELECT name, create_table_query FROM clusterAllReplicas('prod', system.tables)") {
                ("200 OK", format!("{ddl_node1}\n{ddl_node2}\n"))
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_24_cluster =
            plan_clickhouse_baseline(&mock_ch24_cluster.client, &baseline, &target).await?;
        assert_eq!(
            plan_24_cluster.missing_projections["TLocal"],
            ["proj_other"]
        );
        mock_ch24_cluster.handle.abort();

        // 2b. Negative-path ClickHouse 24.8 projection checks:
        // - Non-Code:60 error (e.g. Code: 159 TIMEOUT_EXCEEDED) on system.projections MUST NOT
        //   trigger the system.tables create_table_query fallback or falsely report all
        //   projections missing (single-node and multi-node).
        let mock_ch24_non60 = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("FROM system.tables AS t") {
                (
                    "200 OK",
                    "TLocal\tprojectId\nTLocal\tseverity\n".to_string(),
                )
            } else if sql.contains("FROM system.projections") {
                (
                    "500 Internal Server Error",
                    "Code: 159. DB::Exception: Timeout exceeded. (TIMEOUT_EXCEEDED)".to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let plan_non60 =
            plan_clickhouse_baseline(&mock_ch24_non60.client, &baseline, &target).await?;
        assert!(plan_non60.missing_projections.is_empty());
        assert!(!mock_ch24_non60
            .seen
            .lock()
            .iter()
            .any(|q| q.contains("create_table_query")));
        mock_ch24_non60.handle.abort();

        // - Code: 60 followed by 500 or malformed JSONEachRow on system.tables DDL fallback
        //   degrades cleanly without falsely reporting all baseline projections missing.
        for (single_node, fallback_status, fallback_body) in [
            (true, "500 Internal Server Error", "system.tables failed"),
            (true, "200 OK", "{not-json\n"),
            (
                false,
                "500 Internal Server Error",
                "cluster system.tables failed",
            ),
            (false, "200 OK", "{not-json\n"),
        ] {
            let mock_ch24_bad_fallback = spawn_mock_schema_server(move |sql| {
                if sql.contains("FROM system.clusters") {
                    (
                        "200 OK",
                        if single_node { "1\t1\n" } else { "2\t1\n" }.to_string(),
                    )
                } else if sql.contains("system.databases") {
                    (
                        "200 OK",
                        if single_node { "1\n" } else { "2\n" }.to_string(),
                    )
                } else if sql.contains("FROM system.tables AS t") {
                    ("200 OK", "TLocal\tprojectId\nTLocal\tseverity\n".to_string())
                } else if sql.contains("SELECT name, count() FROM clusterAllReplicas") {
                    ("200 OK", "TLocal\t2\n".to_string())
                } else if sql.contains("system.columns") {
                    (
                        "200 OK",
                        "TLocal\tprojectId\t2\nTLocal\tseverity\t2\n".to_string(),
                    )
                } else if sql.contains("system.projections") {
                    (
                        "404 Not Found",
                        "Code: 60. DB::Exception: Table system.projections does not exist. (UNKNOWN_TABLE)".to_string(),
                    )
                } else if sql.contains("create_table_query") {
                    (fallback_status, fallback_body.to_string())
                } else {
                    ("200 OK", String::new())
                }
            })
            .await?;
            let plan_bad =
                plan_clickhouse_baseline(&mock_ch24_bad_fallback.client, &baseline, &target)
                    .await?;
            assert!(
                plan_bad.missing_projections.is_empty(),
                "single_node={single_node} status={fallback_status} must not fabricate missing projections"
            );
            assert!(mock_ch24_bad_fallback
                .seen
                .lock()
                .iter()
                .any(|q| q.contains("create_table_query")));
            mock_ch24_bad_fallback.handle.abort();
        }

        // 3. Multi-shard migration tracking: shard 2 reads via clusterAllReplicas and sees m_001
        // recorded on shard 1, so it does NOT re-execute m_001.
        let custom = [ClickHouseSchemaMigration {
            name: "m_001",
            description: "multi-shard migration",
            required_tables: &["TLocal"],
            statements: &[
                "ALTER TABLE __OU_DATABASE__.TLocal ON CLUSTER '__OU_CLUSTER__' COMMENT TABLE 'should-not-rerun'",
            ],
        }];
        let mock_multishard_mig = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)")
                && sql.contains("ou_ch_schema_migrations")
            {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', telemetry.ou_ch_schema_migrations)")
            {
                ("200 OK", "m_001\n".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        assert!(
            plan_clickhouse_migrations(&mock_multishard_mig.client, &target, &custom)
                .await?
                .is_empty()
        );
        let applied =
            apply_clickhouse_migrations(&mock_multishard_mig.client, &target, &custom).await?;
        assert!(applied.is_empty());
        assert!(!mock_multishard_mig
            .seen
            .lock()
            .iter()
            .any(|q| q.contains("should-not-rerun")));
        mock_multishard_mig.handle.abort();

        // 4. system.tables error in applied_migration_names propagates instead of silently returning empty.
        let mock_sys_tables_err = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.tables WHERE database") {
                (
                    "500 Internal Server Error",
                    "system.tables unavailable".to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        assert!(
            plan_clickhouse_migrations(&mock_sys_tables_err.client, &target, &custom)
                .await
                .is_err()
        );
        assert!(
            apply_clickhouse_migrations(&mock_sys_tables_err.client, &target, &custom)
                .await
                .is_err()
        );
        mock_sys_tables_err.handle.abort();

        // 5. Pre-clustered rename collision: if legacy non-Distributed table AND `<Table>_preclustered`
        // both exist, apply_clickhouse_baseline returns a clear Schema error instead of silently skipping.
        let sample_baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let mock_collision = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("SELECT name, engine FROM system.tables") {
                (
                    "200 OK",
                    "Events\tMergeTree\nEvents_preclustered\tMergeTree\n".to_string(),
                )
            } else if sql.contains("FROM system.tables AS t") {
                ("200 OK", "Events\tprojectId\nEvents\ttime\n".to_string())
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;
        let collision_err =
            apply_clickhouse_baseline(&mock_collision.client, &sample_baseline, &target).await;
        assert!(
            matches!(collision_err, Err(ClickHouseError::Schema(ref m)) if m.contains("Events_preclustered") && m.contains("already exists")),
            "expected pre-clustered collision error, got {collision_err:?}"
        );
        mock_collision.handle.abort();

        Ok(())
    }
}
