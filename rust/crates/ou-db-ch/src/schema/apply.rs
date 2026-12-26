//! Brings ClickHouse's tables and views to this release.
//!
//! What ClickHouse refuses is left out and said, and all else is done: OneUptime needs its tables,
//! and can do without a view, an index or a column. The step ends early only where a table is
//! missing altogether or ClickHouse does not answer: the server cannot use ClickHouse then either.

use super::{
    applicable_builtin_migrations, apply_clickhouse_migrations, execute_on_cluster,
    existing_table_engines, plan_clickhouse_baseline, BaselineObject, ClickHouseBaseline,
    ClickHouseSchemaPlan, ClickHouseSchemaReport, ClusterTarget, SchemaIssue, SchemaIssueKind,
    TableCreateQueryRow,
};
use crate::client::{clickhouse_error_code_and_type, ClickHouseClient, ClickHouseError};
use std::collections::{BTreeMap, BTreeSet};

/// How long a statement waits for the hosts, in seconds, once one of them was late.
const WAIT_ONCE_A_HOST_WAS_LATE: &str = "1";

/// The longest reason kept of what ClickHouse says.
const MAX_REASON_CHARS: usize = 2_000;

/// Creates the database and every table and materialized view of `baseline` that some host of the
/// cluster lacks, adds the columns, skip indexes and projections that tables lack, makes views anew
/// that differ from the baseline's, and runs the built-in ClickHouse migrations.
///
/// What ClickHouse refuses is in the report and in the log. It is an error only where a table is
/// missing altogether, or where ClickHouse does not answer.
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
    let mut step = SchemaStep {
        client,
        baseline,
        target,
        plan,
        report: ClickHouseSchemaReport::default(),
        refused_tables: Vec::new(),
        was_a_host_late: false,
    };
    step.create_database().await?;
    let set_aside = step.set_older_tables_aside().await?;
    step.create_tables(&set_aside).await?;
    step.add_columns(&set_aside).await?;
    step.add_indexes().await?;
    step.add_projections().await?;
    let live = step.read_tables().await?;
    step.compare_types(&live);
    step.bring_views(&live).await?;
    step.run_migrations().await?;
    step.report.log_undone();
    Ok(step.report)
}

/// The tables and views as they are, on the host that answers.
#[derive(Debug, Default)]
struct LiveSchema {
    /// The type of each column, by its table or view.
    columns: BTreeMap<String, BTreeMap<String, String>>,
    /// The definition of each materialized view.
    views: BTreeMap<String, String>,
}

struct SchemaStep<'a> {
    client: &'a ClickHouseClient,
    baseline: &'a ClickHouseBaseline,
    target: &'a ClusterTarget,
    plan: ClickHouseSchemaPlan,
    report: ClickHouseSchemaReport,
    /// The tables that this host has and another one refused to create.
    refused_tables: Vec<&'a str>,
    /// A host of the cluster did not do a statement in time.
    was_a_host_late: bool,
}

impl<'a> SchemaStep<'a> {
    /// Does `what` with `sql` on every host of the cluster, and answers why ClickHouse refused it,
    /// if it did.
    async fn run(&mut self, what: &str, sql: &str) -> Result<Option<String>, ClickHouseError> {
        let short_wait = [("distributed_ddl_task_timeout", WAIT_ONCE_A_HOST_WAS_LATE)];
        let settings = if self.was_a_host_late {
            &short_wait[..]
        } else {
            &[]
        };
        match execute_on_cluster(self.client, sql, settings).await {
            Ok(late) if late.is_empty() => Ok(None),
            Ok(late) => {
                if !self.was_a_host_late {
                    tracing::warn!(hosts = %late.join(", "), "ClickHouse schema sync: a host of the cluster was late with {what}. ClickHouse does it and what follows there as soon as it can.");
                }
                self.was_a_host_late = true;
                Ok(None)
            }
            Err(error) if is_refusal(&error) => Ok(Some(reason_of(&error))),
            Err(error) => Err(failed(what, &error.to_string())),
        }
    }

    async fn create_database(&mut self) -> Result<(), ClickHouseError> {
        self.report.database_created = !self.plan.database_exists;
        if self.plan.database_exists {
            return Ok(());
        }
        let (database, cluster) = (&self.target.database, &self.target.cluster);
        let what = format!("creating the database {database}");
        let create = format!("CREATE DATABASE IF NOT EXISTS {database} ON CLUSTER '{cluster}'");
        let refused = self.run(&what, &create).await?;
        refused.map_or(Ok(()), |reason| Err(failed(&what, &reason)))
    }

    /// Renames a table from before the cluster that has the name of a Distributed table to
    /// `<name>_preclustered`, for the Distributed table to be created. Where a table of that name is
    /// there already, both are left as they are: each may hold telemetry that the other lacks.
    async fn set_older_tables_aside(&mut self) -> Result<BTreeSet<&'a str>, ClickHouseError> {
        let mut set_aside = BTreeSet::new();
        if !self.plan.database_exists {
            return Ok(set_aside);
        }
        let engines = existing_table_engines(self.client, self.target).await;
        let engines = engines.unwrap_or_default();
        let (database, cluster) = (&self.target.database, &self.target.cluster);
        for table in self.baseline.tables().filter(|t| t.is_distributed()) {
            let name = table.name.as_str();
            let engine = engines.get(name);
            if engine.is_none_or(|engine| engine == "Distributed") {
                continue;
            }
            let aside = format!("{name}_preclustered");
            if engines.contains_key(&aside) {
                self.report.other_refusals.push(format!(
                    "{name}, still the table from before the cluster, was not renamed because {aside} is there already: look at both, then drop or rename {aside}"
                ));
                continue;
            }
            let what = format!("renaming {name}, the table from before the cluster, to {aside}");
            let rename = format!(
                "RENAME TABLE {database}.{name} TO {database}.{aside} ON CLUSTER '{cluster}'"
            );
            if self.run_or_note(&what, &rename).await? {
                set_aside.insert(name);
            }
        }
        Ok(set_aside)
    }

    async fn create_tables(&mut self, set_aside: &BTreeSet<&str>) -> Result<(), ClickHouseError> {
        let baseline = self.baseline;
        self.report.existing = baseline.objects.len();
        for object in &baseline.objects {
            let name = object.name.as_str();
            if !set_aside.contains(name) && !self.plan.missing.contains(&object.name) {
                continue;
            }
            self.report.existing -= 1;
            if object.is_view() {
                continue;
            }
            let what = format!("creating {name}");
            let create = self.target.render(object);
            if self.run_or_note(&what, &create).await? {
                self.report.created.push(object.name.clone());
                continue;
            }
            let there = existing_table_engines(self.client, self.target).await?;
            if !there.contains_key(name) {
                let undone = self.report.undone().unwrap_or(what);
                tracing::error!("ClickHouse schema sync: it stopped without {name}: {undone}");
                return Err(ClickHouseError::Schema(undone));
            }
            self.refused_tables.push(name);
        }
        Ok(())
    }

    /// Adds the columns that tables lack: to a storage table first, then to the Distributed table
    /// over it. That one does not get a column the storage table was refused: a read of it would
    /// fail.
    async fn add_columns(&mut self, set_aside: &BTreeSet<&str>) -> Result<(), ClickHouseError> {
        let baseline = self.baseline;
        let mut refused = BTreeSet::new();
        for table in baseline.tables() {
            let missing = self.plan.missing_columns.remove(&table.name);
            let missing = missing.filter(|_| !set_aside.contains(table.name.as_str()));
            let missing = missing.unwrap_or_default();
            for column in &table.column_definitions {
                let known = (read_name(&table.name), column.name.as_str());
                if !missing.contains(&column.name) || refused.contains(&known) {
                    continue;
                }
                let what = format!("adding the column {} to {}", column.name, table.name);
                let add = self.target.render_add_column(&table.name, column);
                if let Some(reason) = self.run(&what, &add).await? {
                    refused.insert(known);
                    self.report.issues.push(SchemaIssue {
                        column: Some(column.name.clone()),
                        reason: Some(reason),
                        ..SchemaIssue::new(SchemaIssueKind::ColumnNotAdded, known.0)
                    });
                } else {
                    let added = self.report.added_columns.entry(table.name.clone());
                    added.or_default().push(column.name.clone());
                }
            }
        }
        Ok(())
    }

    async fn add_indexes(&mut self) -> Result<(), ClickHouseError> {
        let baseline = self.baseline;
        for table in baseline.tables().filter(|t| t.is_storage_table()) {
            let missing = self.plan.missing_indexes.remove(&table.name);
            let missing = missing.unwrap_or_default();
            for index in &table.skip_indexes {
                if !missing.contains(&index.name) {
                    continue;
                }
                let what = format!("adding the index {} to {}", index.name, table.name);
                let add = self.target.render_add_index(&table.name, index);
                if self.run_or_note(&what, &add).await? {
                    let added = self.report.added_indexes.entry(table.name.clone());
                    added.or_default().push(index.name.clone());
                }
            }
        }
        Ok(())
    }

    async fn add_projections(&mut self) -> Result<(), ClickHouseError> {
        let baseline = self.baseline;
        for table in baseline.tables().filter(|t| t.is_storage_table()) {
            let missing = self.plan.missing_projections.remove(&table.name);
            let missing = missing.unwrap_or_default();
            for projection in &table.projections {
                if !missing.contains(&projection.name) {
                    continue;
                }
                let what = format!(
                    "adding the projection {} to {}",
                    projection.name, table.name
                );
                let add = self.target.render_add_projection(&table.name, projection);
                if self.run_or_note(&what, &add).await? {
                    let added = self.report.added_projections.entry(table.name.clone());
                    added.or_default().push(projection.name.clone());
                }
            }
        }
        Ok(())
    }

    /// Does `what`, for which the Migrations page has no kind of issue, or notes why it could not.
    async fn run_or_note(&mut self, what: &str, sql: &str) -> Result<bool, ClickHouseError> {
        let refused = self.run(what, sql).await?;
        let is_done = refused.is_none();
        let refused = refused.map(|reason| format!("{what} failed: {reason}"));
        self.report.other_refusals.extend(refused);
        Ok(is_done)
    }

    async fn read_tables(&self) -> Result<LiveSchema, ClickHouseError> {
        let mut live = LiveSchema::default();
        let database = &self.target.database;
        let columns = format!(
            "SELECT table, name, type FROM system.columns WHERE database = '{database}' FORMAT TSVRaw"
        );
        for line in self.client.execute_on_server(&columns).await?.lines() {
            let mut fields = line.splitn(3, '\t').map(str::to_string);
            let (table, name, kind) = (fields.next(), fields.next(), fields.next());
            if let (Some(table), Some(name), Some(kind)) = (table, name, kind) {
                live.columns.entry(table).or_default().insert(name, kind);
            }
        }
        let views = format!(
            "SELECT name, create_table_query FROM system.tables WHERE database = '{database}' AND engine = 'MaterializedView' FORMAT JSONEachRow"
        );
        for line in self.client.execute_on_server(&views).await?.lines() {
            let view: TableCreateQueryRow = serde_json::from_str(line).map_err(|error| {
                ClickHouseError::Protocol(format!("expected the definition of a view: {error}"))
            })?;
            live.views.insert(view.name, view.create_table_query);
        }
        Ok(live)
    }

    /// Lists the columns of storage tables whose type is not the release's. Only a data migration
    /// changes a type: it knows what is to become of the rows.
    fn compare_types(&mut self, live: &LiveSchema) {
        for table in self.baseline.tables().filter(|t| t.is_storage_table()) {
            let Some(columns) = live.columns.get(&table.name) else {
                continue;
            };
            for column in &table.column_definitions {
                let kind = columns.get(&column.name);
                let Some(kind) = kind.filter(|kind| !column.is_of_type(kind)) else {
                    continue;
                };
                self.report.issues.push(SchemaIssue {
                    column: Some(column.name.clone()),
                    expected_type: Some(column.column_type().to_string()),
                    actual_type: Some(kind.clone()),
                    is_aggregate: column.is_aggregate(),
                    ..SchemaIssue::new(SchemaIssueKind::ColumnType, read_name(&table.name))
                });
            }
        }
    }

    /// Creates the views that are missing, and makes those anew that lack a column, read another
    /// table, fill another one or lack an aggregate function of the release's.
    async fn bring_views(&mut self, live: &LiveSchema) -> Result<(), ClickHouseError> {
        let baseline = self.baseline;
        for view in baseline.views() {
            let lacks = self.plan.missing_columns.remove(&view.name);
            let stored = live.views.get(&view.name);
            // A user who may not see a definition is answered an empty one.
            let is_other = |stored: &String| !stored.is_empty() && !view.is_defined_by(stored);
            let is_stale = lacks.is_some() || stored.is_some_and(is_other);
            if !is_stale && !self.plan.missing.contains(&view.name) {
                continue;
            }
            // A host refuses every row of a table whose view has nowhere to put it.
            if let Some(reason) = self.lacking_table_of(view) {
                let kind = if is_stale {
                    SchemaIssueKind::ViewLeftAsItIs
                } else {
                    SchemaIssueKind::ViewFailed
                };
                self.list_view(view, kind, reason);
            } else if is_stale {
                self.make_view_anew(view, lacks, live).await?;
            } else {
                self.create_missing_view(view, live).await?;
            }
        }
        Ok(())
    }

    /// Creates a view that is missing, if it can fill its table: else the data migration that makes
    /// the table anew creates the view with it.
    async fn create_missing_view(
        &mut self,
        view: &BaselineObject,
        live: &LiveSchema,
    ) -> Result<(), ClickHouseError> {
        if let Some(reason) = self.other_aggregates(view, live) {
            self.list_view(view, SchemaIssueKind::ViewLeftOut, reason);
        } else if self.create_view(view).await? {
            self.report.created.push(view.name.clone());
        }
        Ok(())
    }

    /// Drops a view and creates the release's in its place, once it is known that ClickHouse takes
    /// that one. No rows are lost: they are in the table it fills.
    async fn make_view_anew(
        &mut self,
        view: &BaselineObject,
        lacks: Option<Vec<String>>,
        live: &LiveSchema,
    ) -> Result<(), ClickHouseError> {
        let mut obstacle = self.obstacle_to(view, live).await?;
        if obstacle.is_none() {
            let (database, cluster) = (&self.target.database, &self.target.cluster);
            let name = &view.name;
            let drop = format!("DROP VIEW IF EXISTS {database}.{name} ON CLUSTER '{cluster}' SYNC");
            obstacle = self.run(&format!("dropping {name}"), &drop).await?;
        }
        if let Some(reason) = obstacle {
            self.list_view(view, SchemaIssueKind::ViewLeftAsItIs, reason);
        } else if self.create_view(view).await? {
            self.report.views_made_anew.push(view.name.clone());
            if let Some(lacks) = lacks {
                self.report.added_columns.insert(view.name.clone(), lacks);
            }
        }
        Ok(())
    }

    /// Creates `view`, and whether ClickHouse took it.
    async fn create_view(&mut self, view: &BaselineObject) -> Result<bool, ClickHouseError> {
        let what = format!("creating {}", view.name);
        let refused = self.run(&what, &self.target.render(view)).await?;
        let is_created = refused.is_none();
        if let Some(reason) = refused {
            self.list_view(view, SchemaIssueKind::ViewFailed, reason);
        }
        Ok(is_created)
    }

    /// That a host lacks a table `view` reads or fills, and could not create it.
    fn lacking_table_of(&self, view: &BaselineObject) -> Option<String> {
        let tables = [view.reads_table(), view.fills_table()];
        let mut refused = self.refused_tables.iter().copied();
        refused
            .find(|name| tables.contains(&Some(*name)))
            .map(|name| format!("{name} could not be created on every host"))
    }

    /// Why `view` could not be created if it was dropped now: what ClickHouse would refuse, or
    /// what the table it fills would not take.
    async fn obstacle_to(
        &self,
        view: &BaselineObject,
        live: &LiveSchema,
    ) -> Result<Option<String>, ClickHouseError> {
        let (Some(fills), Some(select)) = (view.fills_table(), view.materialized_view_select())
        else {
            let reason = "it holds its rows itself, and they would be lost";
            return Ok(Some(reason.to_string()));
        };
        let Some(columns) = live.columns.get(fills) else {
            let reason = format!("{}, which it fills, is missing", read_name(fills));
            return Ok(Some(reason));
        };
        if let Some(reason) = self.other_aggregates(view, live) {
            return Ok(Some(reason));
        }
        let mut lacking = view.columns.iter().filter(|c| !columns.contains_key(*c));
        if let Some(column) = lacking.next() {
            let table = read_name(fills);
            let reason = format!("{table}, which it fills, has no column {column}");
            return Ok(Some(reason));
        }
        // ClickHouse reads the SELECT as it does for the view, and runs nothing.
        let select = self.target.render_sql(select);
        let describe = format!("DESCRIBE TABLE ({select}) FORMAT TSVRaw");
        let described = match self.client.execute_on_server(&describe).await {
            Ok(described) => described,
            Err(error) if is_refusal(&error) => return Ok(Some(reason_of(&error))),
            Err(error) => return Err(error),
        };
        Ok(described.lines().find_map(|line| {
            let mut fields = line.split('\t');
            let (name, kind) = (fields.next()?, fields.next()?);
            let column = view.find_column_def(name)?;
            let is_other = column.is_aggregate() && !column.is_of_type(kind);
            is_other.then(|| {
                let expected = column.column_type();
                format!("its {name} would be {kind} instead of {expected}")
            })
        }))
    }

    /// That aggregate columns of the table `view` fills are of another type than the release's, for
    /// ClickHouse then refuses what the view would insert.
    fn other_aggregates(&self, view: &BaselineObject, live: &LiveSchema) -> Option<String> {
        let fills = view.fills_table()?;
        let table = self.baseline.find_object(fills)?;
        let is_as_released = table.has_aggregate_types(live.columns.get(fills)?);
        let table = read_name(fills);
        (!is_as_released)
            .then(|| format!("aggregate columns of {table}, which it fills, are of another type"))
    }

    fn list_view(&mut self, view: &BaselineObject, kind: SchemaIssueKind, reason: String) {
        let fills = view.fills_table().unwrap_or(&view.name);
        self.report.issues.push(SchemaIssue {
            view: Some(view.name.clone()),
            reason: Some(reason),
            is_aggregate: kind == SchemaIssueKind::ViewLeftOut,
            ..SchemaIssue::new(kind, read_name(fills))
        });
    }

    /// Runs the built-in migrations. One that ClickHouse refuses is run again by the next step.
    async fn run_migrations(&mut self) -> Result<(), ClickHouseError> {
        let migrations = applicable_builtin_migrations(self.baseline);
        match apply_clickhouse_migrations(self.client, self.target, &migrations).await {
            Ok(applied) => self.report.applied_migrations = applied,
            Err(error) if is_refusal(&error) => {
                let refused = in_one_line(&error.to_string());
                self.report.other_refusals.push(refused);
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

/// The name a table's rows are read by: the one of the Distributed table over a storage table.
fn read_name(table: &str) -> &str {
    table.strip_suffix("Local").unwrap_or(table)
}

fn failed(what: &str, reason: &str) -> ClickHouseError {
    ClickHouseError::Schema(format!("{what} failed: {reason}"))
}

/// Whether ClickHouse itself turned a statement down. Any other error says that it did not answer.
fn is_refusal(error: &ClickHouseError) -> bool {
    clickhouse_error_code_and_type(&error.to_string()).is_some()
}

/// What ClickHouse says of a statement it turned down.
fn reason_of(error: &ClickHouseError) -> String {
    let said = error.to_string();
    in_one_line(said.find("Code: ").map_or(&said, |at| &said[at..]))
}

fn in_one_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").chars().take(MAX_REASON_CHARS).collect()
}
