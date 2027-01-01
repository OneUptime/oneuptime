//! The lists of rules that a project sets for its telemetry: which rules of a list are read, and
//! which are left out where more are on than that. A save that makes a list longer is refused.

use crate::budget_gate::format_with_commas;
use crate::telemetry_config::TelemetryConfigKind;
use async_trait::async_trait;
use ou_db_pg::hooks::create_limit::project_lock_key;
use ou_db_pg::service::PostgresErrorTranslator;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgConnection};
use std::sync::Arc;
use uuid::Uuid;

/// The most rules of a list that are read.
const MAX_RULES: i64 = 10_000;

/// The most that they have in all, in MB. As many as are read fit with filters as long as they
/// may be.
const MAX_MB: i64 = 8;

/// The first metric rules of a service: so many of them, with so many KB at most.
const FIRST_RULES: i64 = 100;
const FIRST_KB: i64 = 80;

/// What a rule has beside its values, in bytes.
pub(crate) const BYTES_OF_A_ROW: usize = 128;

/// A list of rules that a project sets for its telemetry.
///
/// A list may have more rules on than are read, from before a save that makes it so was refused.
/// The rules that were there first are read then, wherever in the list the others were put:
/// nobody takes a rule away from others by adding some.
#[derive(Debug)]
pub struct RuleList {
    /// Its table.
    pub table: &'static str,
    /// What its rules are called: "log drop filters".
    what: &'static str,
    /// Whose a rule is, whether it is on, and what is read of it beside its numbers.
    columns: &'static [&'static str],
    /// How many of them are read at most.
    most: i64,
    of: Of,
}

/// Whose rules are in a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    /// The project's.
    Project,
    /// Those of its pipelines: the column that names one, and the pipelines' table.
    Pipelines(&'static str, &'static str),
    /// Those for every service, and those for single ones. As much is read of the services' rules
    /// together as of those for every service, and no more can be on, so a rule that is added for
    /// one service takes none from another. Half of it only the first rules of each service can
    /// have: a few services with many rules leave the others theirs. Where more were on before,
    /// the first rules of each service are read before the later ones of any.
    Services,
}

const PIPELINE: RuleList = RuleList {
    table: "LogPipeline",
    what: "log pipelines",
    columns: &["projectId", "isEnabled", "name", "filterQuery"],
    most: MAX_RULES,
    of: Of::Project,
};

const PROCESSOR: RuleList = RuleList {
    table: "LogPipelineProcessor",
    what: "log pipeline processors",
    columns: &[
        "projectId",
        "isEnabled",
        "name",
        "processorType",
        "configuration",
    ],
    // As many as fit.
    most: i64::MAX,
    of: Of::Pipelines("logPipelineId", "LogPipeline"),
};

const DROP_FILTER: RuleList = RuleList {
    table: "LogDropFilter",
    what: "log drop filters",
    columns: &["projectId", "isEnabled", "name", "filterQuery", "action"],
    most: MAX_RULES,
    of: Of::Project,
};

const SCRUB_RULE: RuleList = RuleList {
    table: "LogScrubRule",
    what: "log scrub rules",
    columns: &[
        "projectId",
        "isEnabled",
        "serviceId",
        "name",
        "patternType",
        "customRegex",
        "scrubAction",
        "fieldsToScrub",
        "attributeKeys",
    ],
    most: MAX_RULES,
    of: Of::Project,
};

static LOG_PIPELINES: [RuleList; 2] = [PIPELINE, PROCESSOR];
static LOG_DROP_FILTERS: [RuleList; 1] = [DROP_FILTER];
static LOG_SCRUB_RULES: [RuleList; 1] = [SCRUB_RULE];
static TRACE_PIPELINES: [RuleList; 2] = [
    RuleList {
        table: "TracePipeline",
        what: "trace pipelines",
        ..PIPELINE
    },
    RuleList {
        table: "TracePipelineProcessor",
        what: "trace pipeline processors",
        of: Of::Pipelines("tracePipelineId", "TracePipeline"),
        ..PROCESSOR
    },
];
static TRACE_DROP_FILTERS: [RuleList; 1] = [RuleList {
    table: "TraceDropFilter",
    what: "trace drop filters",
    ..DROP_FILTER
}];
static TRACE_SCRUB_RULES: [RuleList; 1] = [RuleList {
    table: "TraceScrubRule",
    what: "trace scrub rules",
    ..SCRUB_RULE
}];
static METRIC_PIPELINE_RULES: [RuleList; 1] = [RuleList {
    table: "MetricPipelineRule",
    what: "metric pipeline rules",
    columns: &[
        "projectId",
        "isEnabled",
        "serviceId",
        "ruleType",
        "filterCondition",
        "filters",
        "renameFromKey",
        "renameToKey",
        "addAttributeKey",
        "addAttributeValue",
        "redactReplacement",
    ],
    most: MAX_RULES,
    of: Of::Services,
}];
static LLM_MODEL_PRICES: [RuleList; 1] = [RuleList {
    table: "LlmModelPrice",
    what: "LLM model prices",
    columns: &[
        "projectId",
        "isEnabled",
        "modelPrefix",
        "inputPricePerMillionTokensInUSD",
        "outputPricePerMillionTokensInUSD",
    ],
    most: MAX_RULES,
    of: Of::Project,
}];

impl TelemetryConfigKind {
    /// Its lists, one for each of its [`tables`](Self::tables).
    pub fn lists(self) -> &'static [RuleList] {
        match self {
            Self::LogPipelines => &LOG_PIPELINES,
            Self::LogDropFilters => &LOG_DROP_FILTERS,
            Self::LogScrubRules => &LOG_SCRUB_RULES,
            Self::TracePipelines => &TRACE_PIPELINES,
            Self::TraceDropFilters => &TRACE_DROP_FILTERS,
            Self::TraceScrubRules => &TRACE_SCRUB_RULES,
            Self::MetricPipelineRules => &METRIC_PIPELINE_RULES,
            Self::LlmModelPrices => &LLM_MODEL_PRICES,
        }
    }
}

impl RuleList {
    /// The `columns` of the rules of the project `$1` that are read, in the order of the list. A
    /// row says its rule's turn to be read (`nth`), and how many are on (`in_all`).
    pub(crate) fn read_sql(&self, columns: &str) -> String {
        let Self { table, most, .. } = self;
        // Two rules at one place the older first. A price has no place.
        let order = match *table {
            "LlmModelPrice" => r#""modelPrefix""#,
            _ => r#""sortOrder", "createdAt""#,
        };
        format!(
            r#"SELECT {columns}, nth, in_all FROM ({}) AS "{table}"
               WHERE nth <= {most} AND taken <= {MAX_MB} * 1024 * 1024 ORDER BY {order}, "_id""#,
            self.in_turn()
        )
    }

    /// How many rules of the project `$1` are on.
    pub(crate) fn count_sql(&self) -> String {
        format!("SELECT count(*) FROM ({}) AS rules", self.in_turn())
    }

    /// The rules of the project `$1` that are on, each with its turn, and with what it and those
    /// before it have (`taken`).
    fn in_turn(&self) -> String {
        let room = match self.of {
            Of::Services => r#"PARTITION BY "serviceId" IS NULL"#,
            Of::Project | Of::Pipelines(..) => "",
        };
        let whose = match self.of {
            // Its own ones, also where another project's was stored with the ID of its pipeline.
            Of::Pipelines(column, pipelines) => format!(
                r#""projectId" = $1 AND "{column}" IN (SELECT "_id" FROM "{pipelines}"
                                  WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL)"#
            ),
            Of::Project | Of::Services => r#""projectId" = $1"#.to_string(),
        };
        // One that can never be read, as it alone has too much, comes after all others.
        format!(
            r#"SELECT *, row_number() OVER turn AS nth, sum(bytes) OVER turn AS taken, count(*) OVER () AS in_all
               FROM ({}) AS sized
               WINDOW turn AS ({room} ORDER BY bytes > {MAX_MB} * 1024 * 1024, part, "createdAt", "_id")"#,
            self.sized(&whose)
        )
    }

    /// The rules that are on of those that are `whose`, each with what it has (`bytes`), and with
    /// the `part` of its service's rules that it is in, where those of the services share what is
    /// read: the first ones are part 0.
    fn sized(&self, whose: &str) -> String {
        let (table, columns) = (self.table, self.columns.join(r#"", ""#));
        let (part, own) = match self.of {
            Of::Services => (
                format!(
                    "greatest((row_number() OVER own - 1) / {FIRST_RULES}, sum(bytes) OVER own / ({FIRST_KB} * 1024))"
                ),
                r#"WINDOW own AS (PARTITION BY "serviceId" ORDER BY "createdAt", "_id")"#,
            ),
            Of::Project | Of::Pipelines(..) => ("0".to_string(), ""),
        };
        format!(
            r#"SELECT *, {part} AS part
               FROM (SELECT *, {BYTES_OF_A_ROW} + octet_length(concat("{columns}")) AS bytes
                     FROM "{table}" WHERE {whose} AND "isEnabled" = true AND "deletedAt" IS NULL) AS are_on
               {own}"#
        )
    }
}

/// Refuses a save that leaves more rules of a list on than are read, or more later rules of
/// services than half of that.
#[derive(Debug, Clone, Copy)]
pub struct RuleListHooks(pub &'static RuleList);

#[async_trait]
impl ModelHooks for RuleListHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            create_by.writes.push(Arc::new(*self));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks {
            update_by.writes.push(Arc::new(*self));
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// It writes nothing: once the rule is written, it looks at what the list is then.
#[async_trait]
impl WritesWithRecord for RuleListHooks {
    fn columns(&self) -> &'static [&'static str] {
        self.0.columns
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let list = self.0;
        let was_on = before.get("isEnabled") == Some(&Value::Bool(true));
        let is_off = after.get("isEnabled") == Some(&Value::Bool(false));
        if is_off || (was_on && before == after) {
            return Ok(());
        }
        let failed =
            |error: sqlx::Error| PostgresErrorTranslator::translate_sqlx(&error, Some(list.table));
        let id = |column: &str| {
            let id = after.get(column).and_then(relation_id::read)?;
            Uuid::parse_str(&id).ok()
        };
        let Some(project) = id("projectId") else {
            return Err(DbError::Database(format!(
                "{} without a project",
                list.table
            )));
        };
        // One save after another, each with what those before it left.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(project_lock_key(list.table, project))
            .execute(&mut *connection)
            .await
            .map_err(failed)?;

        let by_service = list.of == Of::Services;
        let service = id("serviceId").filter(|_| by_service);
        // The rules that share what is read with this one, and whether its service has later ones
        // than its first.
        let (whose, has_later) = if by_service {
            (
                r#""projectId" = $1 AND ("serviceId" IS NULL) = ($2::uuid IS NULL)"#,
                r#"bool_or("serviceId" = $2 AND part > 0)"#,
            )
        } else {
            (r#""projectId" = $1 AND $2::uuid IS NULL"#, "false")
        };
        // One that was on in the list can be changed to anything that has no more.
        let was_in_it =
            was_on && !(by_service && before.get("serviceId") != after.get("serviceId"));
        let was = if was_in_it {
            before.clone()
        } else {
            PgRow::new()
        };
        let sql = format!(
            r#"SELECT count(*) > {most},
                      coalesce(sum(bytes) > {MAX_MB} * 1024 * 1024, false),
                      coalesce({has_later} AND count(*) FILTER (WHERE part > 0) > {most} / 2, false),
                      coalesce({has_later} AND sum(bytes) FILTER (WHERE part > 0) > {MAX_MB} * 1024 * 1024 / 2, false),
                      coalesce((SELECT sum(octet_length(value)) FROM jsonb_each_text($3))
                               >= (SELECT sum(octet_length(value)) FROM jsonb_each_text($4)), false)
               FROM ({}) AS rules"#,
            list.sized(whose),
            most = list.most,
        );
        let (too_many, too_much, too_many_later, too_much_later, has_no_more): (
            bool,
            bool,
            bool,
            bool,
            bool,
        ) = sqlx::query_as(AssertSqlSafe(sql))
            .bind(project)
            .bind(service)
            .bind(Value::Object(was))
            .bind(Value::Object(after.clone()))
            .fetch_one(connection)
            .await
            .map_err(failed)?;

        let what = match (by_service, service) {
            (true, Some(_)) => format!("{} for single services", list.what),
            (true, None) => format!("{} that apply to every service", list.what),
            (false, _) => format!("{} of a project", list.what),
        };
        let later = format!(" beyond the first {FIRST_RULES}, or {FIRST_KB}\u{a0}KB, of each");
        for (too_many, too_much, most, most_mb, beyond) in [
            (too_many, too_much, list.most, MAX_MB, ""),
            (
                too_many_later,
                too_much_later,
                list.most / 2,
                MAX_MB / 2,
                later.as_str(),
            ),
        ] {
            if too_many && !was_in_it {
                let most = format_with_commas(most.unsigned_abs());
                return Err(DbError::BadData(format!(
                    "At most {most} {what} can be on{beyond}. Turn off or delete one first."
                )));
            }
            if too_much && !has_no_more {
                return Err(DbError::BadData(format!(
                    "At most {most_mb}\u{a0}MB of {what} can be on{beyond}. Make this one shorter, or turn off or delete others first."
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_ingest_reads_rules_from_has_its_list() {
        for kind in TelemetryConfigKind::ALL {
            let lists: Vec<&str> = kind.lists().iter().map(|list| list.table).collect();
            assert_eq!(lists, kind.tables());
            assert_eq!(kind.lists()[0].what, kind.what());
        }
    }
}
