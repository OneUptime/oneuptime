//! The db catalog on MongoDB (Node's `Executors/Database/MongoDiagnostics.ts`): admin commands
//! only - ping, buildInfo, hello, the `$currentOp` aggregation, serverStatus, replSetGetStatus,
//! listDatabases, listCollections with `$collStats`, getParameter - each with `maxTimeMS` so the
//! server stops it within the job's budget. The catalog's typed values are data in the command
//! documents (a database name is compared as a `$literal`, never read as a field path), never
//! code.
//!
//! Operation listings leave out the agent's own operations (its appName) and print each
//! operation's command as a query SHAPE: keys kept, the collection kept, every value "?" - a
//! filter's values are customers' data.
//!
//! The one write, cancel-query (`killOp`), first looks up the agent's own connection (hello's
//! `connectionId`) and the target operation, and never kills an operation of the agent's own
//! connection or appName, an internal operation (one that is not a client connection's, desc
//! "conn..."), an idle one or one that is not there. MongoDB has no "end one session" command
//! the catalog offers: terminate-session is not in its catalog.

use super::drivers::MongoConnection;
use super::output::{
    col, col_as, field, fields, format_bytes, json_col, limit_rows, mongo_command_shape, note,
    records, table, titled_fields, titled_table, OutputColumn, OutputField, OutputSection,
};
use super::types::{
    argument_string, argument_text, failed, flag_integer, flag_string, not_run, refused_by_agent,
    session_id_of, DbError, DiagnosticOutcome, DiagnosticRun, EngineProbe,
    DATABASE_AI_AGENT_APPLICATION_NAME,
};
use super::value::{
    iso_from_millis, js_json, js_round, js_string_order, locale_compare, millis_from_iso,
    to_number, Obj, Val,
};
use ou_resource_policy::database::{
    is_database_credential_setting_name, DATABASE_DEFAULT_ROW_LIMIT, DATABASE_MAX_ROW_LIMIT,
};

/// How long (at most) any one command may run on the server, by default.
const DEFAULT_MAX_TIME_MS: u64 = 10_000;
/// db table-sizes looks at no more collections than this.
pub const MONGO_TABLE_SIZES_MAX_COLLECTIONS: usize = 300;
/// A serverStatus section larger than this is left out of the overview.
pub const MONGO_INFO_OVERVIEW_SECTION_CHARS: usize = 2_048;

/// MongoDB's generic command arguments: `db settings maxTimeMS` would set the getParameter
/// command's own option instead of naming a parameter.
const GENERIC_COMMAND_ARGUMENTS: &[&str] = &[
    "apiDeprecationErrors",
    "apiStrict",
    "apiVersion",
    "autocommit",
    "comment",
    "getParameter",
    "lsid",
    "maxTimeMS",
    "maxTimeMSOpOnly",
    "readConcern",
    "readPreference",
    "startTransaction",
    "txnNumber",
    "writeConcern",
];

/// What serverStatus sends besides its sections.
const REPLY_METADATA_KEYS: &[&str] = &[
    "ok",
    "$clusterTime",
    "operationTime",
    "$configTime",
    "$topologyTime",
    "lastCommittedOpTime",
];

const OPERATION_PROJECTION_KEYS: &[&str] = &[
    "opid",
    "type",
    "active",
    "secs_running",
    "op",
    "ns",
    "desc",
    "client",
    "appName",
    "effectiveUsers",
    "waitingForLock",
    "planSummary",
    "command",
    "connectionId",
    "locks",
    "transaction",
];

fn projection(keys: &[&str]) -> Val {
    Val::Obj(
        keys.iter()
            .map(|key| ((*key).to_string(), Val::Num(1.0)))
            .collect(),
    )
}

fn operation_columns() -> Vec<OutputColumn> {
    vec![
        col("opid"),
        col("active"),
        col_as("secs_running", "secs"),
        col("op"),
        col("ns"),
        col("client"),
        col_as("appName", "app"),
        col("user"),
        col_as("waitingForLock", "waiting_for_lock"),
        col("desc"),
        json_col("command"),
    ]
}

fn obj(pairs: Vec<(&str, Val)>) -> Val {
    Val::Obj(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn command_of(pairs: Vec<(&str, Val)>) -> Obj {
    pairs
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

fn num(value: u64) -> Val {
    Val::from(value)
}

fn max_time(run: Option<&DiagnosticRun<'_>>) -> Val {
    num(run.map_or(DEFAULT_MAX_TIME_MS, |run| run.statement_timeout_ms.max(1)))
}

async fn admin_command(connection: &mut dyn MongoConnection, command: Obj) -> Result<Obj, DbError> {
    connection.command("admin", command).await
}

/// `hello` (MongoDB 4.4.2+), or `isMaster` on an older server, which answers the same fields
/// (`ismaster` instead of `isWritablePrimary`).
async fn hello(connection: &mut dyn MongoConnection) -> Result<Obj, DbError> {
    match admin_command(connection, command_of(vec![("hello", Val::Num(1.0))])).await {
        Ok(reply) => Ok(reply),
        // 59 CommandNotFound
        Err(err) if err.mongo_code == Some(59) => {
            let reply =
                admin_command(connection, command_of(vec![("isMaster", Val::Num(1.0))])).await?;
            let primary = reply.at("ismaster");
            Ok(reply.with("isWritablePrimary", primary))
        }
        Err(err) => Err(err),
    }
}

fn first_batch(reply: &Obj) -> Vec<Obj> {
    reply
        .get("cursor")
        .and_then(Val::as_object)
        .and_then(|cursor| cursor.get("firstBatch"))
        .and_then(Val::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| entry.as_object().cloned())
        .collect()
}

/// `readMongoDate`: an EJSON date (`{"$date": iso | millis | {"$numberLong"}}`) or ISO text, in
/// milliseconds.
pub fn read_mongo_date(value: &Val) -> Option<f64> {
    let mut raw = value.clone();
    if let Some(inner) = value.as_object().and_then(|object| object.get("$date")) {
        raw = inner.clone();
        if let Some(long) = inner
            .as_object()
            .and_then(|object| object.get("$numberLong"))
        {
            raw = Val::Num(to_number(long).unwrap_or(f64::NAN));
        }
    }
    match raw {
        Val::Num(ms) if ms.is_finite() => iso_from_millis(ms).map(|_| ms),
        Val::Str(text) => millis_from_iso(&text),
        _ => None,
    }
}

/// `"user@db"` of an operation's first effective user.
fn operation_user(operation: &Obj) -> Val {
    match operation
        .get("effectiveUsers")
        .and_then(Val::as_array)
        .and_then(|users| users.first())
        .and_then(Val::as_object)
    {
        Some(first) => {
            let part = |key: &str| match first.at(key) {
                Val::Null => String::new(),
                other => other.js_string(),
            };
            Val::Str(format!("{}@{}", part("user"), part("db")))
        }
        None => Val::Null,
    }
}

/// An operation as a row: its user joined, its command reduced to a shape.
fn operation_row(operation: Obj) -> Obj {
    let user = operation_user(&operation);
    let command = match operation.get("command") {
        None => Val::Null,
        Some(command) => mongo_command_shape(command, 0),
    };
    operation.with("user", user).with("command", command)
}

/// The `$currentOp` aggregation on admin: `filter` narrows it, the agent's own operations never
/// show, `limit` + 1 rows come back.
async fn current_ops(
    connection: &mut dyn MongoConnection,
    idle_connections: bool,
    filter: Obj,
    sort: Vec<(&str, f64)>,
    limit: u64,
    max_time_ms: Val,
) -> Result<Vec<Obj>, DbError> {
    let matched = filter.with(
        "appName",
        obj(vec![(
            "$ne",
            Val::Str(DATABASE_AI_AGENT_APPLICATION_NAME.to_string()),
        )]),
    );
    let reply = admin_command(
        connection,
        command_of(vec![
            ("aggregate", Val::Num(1.0)),
            (
                "pipeline",
                Val::Arr(vec![
                    obj(vec![(
                        "$currentOp",
                        obj(vec![
                            ("allUsers", Val::Bool(true)),
                            ("idleConnections", Val::Bool(idle_connections)),
                        ]),
                    )]),
                    obj(vec![("$match", Val::Obj(matched))]),
                    obj(vec![(
                        "$sort",
                        Val::Obj(
                            sort.into_iter()
                                .map(|(key, order)| (key.to_string(), Val::Num(order)))
                                .collect(),
                        ),
                    )]),
                    obj(vec![("$limit", num(limit))]),
                    obj(vec![("$project", projection(OPERATION_PROJECTION_KEYS))]),
                ]),
            ),
            ("cursor", obj(vec![("batchSize", num(limit))])),
            ("maxTimeMS", max_time_ms),
        ]),
    )
    .await?;
    Ok(first_batch(&reply))
}

/// `buildSessionMatch`: the `$match` for db sessions' `--state`, `--user` and `--database`.
pub fn build_session_match(state: Option<&str>, user: Option<&str>, database: Option<&str>) -> Obj {
    let mut filter = Obj::new();
    match state {
        Some("active") => filter.insert("active", Val::Bool(true)),
        Some("idle") => filter.insert("active", Val::Bool(false)),
        Some("idle-in-transaction") => {
            filter.insert("active", Val::Bool(false));
            filter.insert("transaction", obj(vec![("$exists", Val::Bool(true))]));
        }
        _ => {}
    }
    if let Some(user) = user {
        filter.insert("effectiveUsers.user", Val::Str(user.to_string()));
    }
    if let Some(database) = database {
        // The namespace's database part, compared as a literal (never a $field path).
        filter.insert(
            "$expr",
            obj(vec![(
                "$eq",
                Val::Arr(vec![
                    obj(vec![(
                        "$arrayElemAt",
                        Val::Arr(vec![
                            obj(vec![(
                                "$split",
                                Val::Arr(vec![
                                    obj(vec![(
                                        "$ifNull",
                                        Val::Arr(vec![
                                            Val::Str("$ns".into()),
                                            Val::Str(String::new()),
                                        ]),
                                    )]),
                                    Val::Str(".".into()),
                                ]),
                            )]),
                            Val::Num(0.0),
                        ]),
                    )]),
                    obj(vec![("$literal", Val::Str(database.to_string()))]),
                ]),
            )]),
        );
    }
    filter
}

fn object_at(parent: &Obj, key: &str) -> Obj {
    parent.object_at(key)
}

fn fields_of(object: &Obj) -> Vec<OutputField> {
    object
        .entries()
        .iter()
        .map(|(name, value)| field(name, value.clone()))
        .collect()
}

fn with_note(mut sections: Vec<OutputSection>, more: Option<OutputSection>) -> Vec<OutputSection> {
    sections.extend(more);
    sections
}

// ---- Reads ------------------------------------------------------------------------------------

async fn run_read(
    connection: &mut dyn MongoConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let command = run.command;
    let limit = flag_integer(command, "limit", DATABASE_DEFAULT_ROW_LIMIT);
    let more = format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT}).");
    Ok(match command.operation.name {
        "ping" => {
            admin_command(connection, command_of(vec![("ping", Val::Num(1.0))])).await?;
            DiagnosticOutcome::Ok(vec![fields(vec![field(
                "status",
                "ok (MongoDB answered ping)",
            )])])
        }
        "version" => {
            let build =
                admin_command(connection, command_of(vec![("buildInfo", Val::Num(1.0))])).await?;
            let role = hello(connection).await?;
            DiagnosticOutcome::Ok(vec![fields(vec![
                field("version", build.at("version")),
                field("gitVersion", build.at("gitVersion")),
                field("modules", build.at("modules")),
                field("allocator", build.at("allocator")),
                field("bits", build.at("bits")),
                field("setName", role.at("setName")),
                field("isWritablePrimary", role.at("isWritablePrimary")),
                field("secondary", role.at("secondary")),
                field("msg", role.at("msg")),
            ])])
        }
        "sessions" => {
            let state = flag_string(command, "state");
            let rows = current_ops(
                connection,
                matches!(state.as_deref(), Some("idle" | "idle-in-transaction")),
                build_session_match(
                    state.as_deref(),
                    flag_string(command, "user").as_deref(),
                    flag_string(command, "database").as_deref(),
                ),
                vec![("active", -1.0), ("secs_running", -1.0), ("opid", 1.0)],
                limit + 1,
                max_time(Some(run)),
            )
            .await?;
            let (rows, more_note) = limit_rows(
                rows.into_iter().map(operation_row).collect(),
                limit,
                &format!("{more} Or narrow with --state, --user or --database."),
            );
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    operation_columns(),
                    rows,
                    Some(if state.is_some() {
                        "No operations match (the agent's own are not listed)."
                    } else {
                        "No operation is running (the agent's own are not listed; --state idle lists idle connections)."
                    }),
                )],
                more_note,
            ))
        }
        "long-queries" => {
            let min_seconds = flag_integer(command, "min-seconds", 5);
            let rows = current_ops(
                connection,
                false,
                command_of(vec![
                    ("active", Val::Bool(true)),
                    ("secs_running", obj(vec![("$gte", num(min_seconds))])),
                ]),
                vec![("secs_running", -1.0), ("opid", 1.0)],
                limit + 1,
                max_time(Some(run)),
            )
            .await?;
            let (rows, more_note) = limit_rows(
                rows.into_iter().map(operation_row).collect(),
                limit,
                &format!("{more} Or raise --min-seconds."),
            );
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    operation_columns(),
                    rows,
                    Some(&format!(
                        "No operation has been running for {min_seconds} seconds or more."
                    )),
                )],
                more_note,
            ))
        }
        "blocking" => {
            let rows = current_ops(
                connection,
                false,
                command_of(vec![("waitingForLock", Val::Bool(true))]),
                vec![("secs_running", -1.0), ("opid", 1.0)],
                limit + 1,
                max_time(Some(run)),
            )
            .await?;
            let (rows, more_note) =
                limit_rows(rows.into_iter().map(operation_row).collect(), limit, &more);
            DiagnosticOutcome::Ok(with_note(
                vec![records(
                    "Operations waiting for a lock (MongoDB does not name the holder: db locks lists who holds what)",
                    vec![
                        col("opid"),
                        col("secs_running"),
                        col("op"),
                        col("ns"),
                        col("client"),
                        col("appName"),
                        col("user"),
                        col("desc"),
                        json_col("locks"),
                        json_col("command"),
                    ],
                    rows,
                    Some("No operation is waiting for a lock."),
                )],
                more_note,
            ))
        }
        "locks" => {
            let rows = current_ops(
                connection,
                false,
                command_of(vec![(
                    "locks",
                    obj(vec![
                        ("$exists", Val::Bool(true)),
                        ("$ne", Val::Obj(Obj::new())),
                    ]),
                )]),
                vec![
                    ("waitingForLock", -1.0),
                    ("secs_running", -1.0),
                    ("opid", 1.0),
                ],
                limit + 1,
                max_time(Some(run)),
            )
            .await?;
            let (rows, more_note) =
                limit_rows(rows.into_iter().map(operation_row).collect(), limit, &more);
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    vec![
                        col("opid"),
                        col("active"),
                        col_as("secs_running", "secs"),
                        col("op"),
                        col("ns"),
                        col_as("waitingForLock", "waiting_for_lock"),
                        col("desc"),
                        json_col("locks"),
                    ],
                    rows,
                    Some("No operation holds or awaits a lock."),
                )],
                more_note,
            ))
        }
        "replication" => run_replication(connection, run).await?,
        "connections" => {
            let status = admin_command(
                connection,
                command_of(vec![
                    ("serverStatus", Val::Num(1.0)),
                    ("maxTimeMS", max_time(Some(run))),
                ]),
            )
            .await?;
            let groups = first_batch(
                &admin_command(
                    connection,
                    command_of(vec![
                        ("aggregate", Val::Num(1.0)),
                        (
                            "pipeline",
                            Val::Arr(vec![
                                obj(vec![(
                                    "$currentOp",
                                    obj(vec![
                                        ("allUsers", Val::Bool(true)),
                                        ("idleConnections", Val::Bool(true)),
                                    ]),
                                )]),
                                obj(vec![(
                                    "$match",
                                    obj(vec![(
                                        "connectionId",
                                        obj(vec![("$exists", Val::Bool(true))]),
                                    )]),
                                )]),
                                obj(vec![(
                                    "$group",
                                    obj(vec![
                                        (
                                            "_id",
                                            obj(vec![
                                                (
                                                    "app",
                                                    obj(vec![(
                                                        "$ifNull",
                                                        Val::Arr(vec![
                                                            Val::Str("$appName".into()),
                                                            Val::Str(String::new()),
                                                        ]),
                                                    )]),
                                                ),
                                                (
                                                    "user",
                                                    obj(vec![(
                                                        "$ifNull",
                                                        Val::Arr(vec![
                                                            obj(vec![(
                                                                "$arrayElemAt",
                                                                Val::Arr(vec![
                                                                    Val::Str(
                                                                        "$effectiveUsers.user"
                                                                            .into(),
                                                                    ),
                                                                    Val::Num(0.0),
                                                                ]),
                                                            )]),
                                                            Val::Str(String::new()),
                                                        ]),
                                                    )]),
                                                ),
                                            ]),
                                        ),
                                        (
                                            "connectionIds",
                                            obj(vec![(
                                                "$addToSet",
                                                Val::Str("$connectionId".into()),
                                            )]),
                                        ),
                                        (
                                            "active",
                                            obj(vec![(
                                                "$sum",
                                                obj(vec![(
                                                    "$cond",
                                                    Val::Arr(vec![
                                                        Val::Str("$active".into()),
                                                        Val::Num(1.0),
                                                        Val::Num(0.0),
                                                    ]),
                                                )]),
                                            )]),
                                        ),
                                    ]),
                                )]),
                                obj(vec![(
                                    "$project",
                                    obj(vec![
                                        ("_id", Val::Num(0.0)),
                                        ("app", Val::Str("$_id.app".into())),
                                        ("user", Val::Str("$_id.user".into())),
                                        (
                                            "connections",
                                            obj(vec![("$size", Val::Str("$connectionIds".into()))]),
                                        ),
                                        ("active", Val::Num(1.0)),
                                    ]),
                                )]),
                                obj(vec![(
                                    "$sort",
                                    obj(vec![
                                        ("connections", Val::Num(-1.0)),
                                        ("app", Val::Num(1.0)),
                                    ]),
                                )]),
                                obj(vec![("$limit", num(DATABASE_MAX_ROW_LIMIT))]),
                            ]),
                        ),
                        (
                            "cursor",
                            obj(vec![("batchSize", num(DATABASE_MAX_ROW_LIMIT))]),
                        ),
                        ("maxTimeMS", max_time(Some(run))),
                    ]),
                )
                .await?,
            );
            let connections = object_at(&status, "connections");
            DiagnosticOutcome::Ok(vec![
                fields(fields_of(&connections)),
                titled_table(
                    "Connections by application and user ($currentOp)",
                    vec![col("app"), col("user"), col("connections"), col("active")],
                    groups,
                    None,
                ),
            ])
        }
        "database-sizes" => {
            let reply = admin_command(
                connection,
                command_of(vec![
                    ("listDatabases", Val::Num(1.0)),
                    ("maxTimeMS", max_time(Some(run))),
                ]),
            )
            .await?;
            let mut databases: Vec<Obj> = reply
                .get("databases")
                .and_then(Val::as_array)
                .unwrap_or_default()
                .iter()
                .filter_map(|entry| entry.as_object().cloned())
                .collect();
            let size = |row: &Obj| to_number(&row.at("sizeOnDisk")).unwrap_or(0.0);
            databases.sort_by(|a, b| {
                (size(b) - size(a))
                    .partial_cmp(&0.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let (rows, more_note) = limit_rows(databases, DATABASE_MAX_ROW_LIMIT, "");
            let rows = rows
                .into_iter()
                .map(|row| {
                    let shown = format_bytes(&row.at("sizeOnDisk"));
                    row.with("size", Val::Str(shown))
                })
                .collect();
            let total = format_bytes(&reply.at("totalSize"));
            let mut sections = with_note(
                vec![table(
                    vec![
                        col_as("name", "database"),
                        col("size"),
                        col_as("sizeOnDisk", "size_bytes"),
                        col("empty"),
                    ],
                    rows,
                    None,
                )],
                more_note,
            );
            sections.push(note(format!(
                "Total size on disk: {}.",
                if total.is_empty() { "unknown" } else { &total }
            )));
            DiagnosticOutcome::Ok(sections)
        }
        "table-sizes" => run_collection_sizes(connection, run, limit).await?,
        "settings" => run_settings(connection, argument_string(command)).await?,
        "info" => run_info(connection, run, argument_string(command)).await?,
        "memory" => {
            let status = admin_command(
                connection,
                command_of(vec![
                    ("serverStatus", Val::Num(1.0)),
                    ("maxTimeMS", max_time(Some(run))),
                ]),
            )
            .await?;
            let mem = object_at(&status, "mem");
            let cache = object_at(&object_at(&status, "wiredTiger"), "cache");
            let tcmalloc = object_at(&object_at(&status, "tcmalloc"), "generic");
            let cache_fields = [
                "maximum bytes configured",
                "bytes currently in the cache",
                "tracked dirty bytes in the cache",
                "bytes read into cache",
                "bytes written from cache",
                "pages evicted by application threads",
                "pages read into cache",
                "pages written from cache",
            ];
            DiagnosticOutcome::Ok(vec![
                titled_fields("Process memory (MiB)", fields_of(&mem)),
                titled_fields(
                    "WiredTiger cache",
                    cache_fields
                        .iter()
                        .filter_map(|name| cache.get(name).map(|value| field(name, value.clone())))
                        .collect(),
                ),
                titled_fields("Allocator", fields_of(&tcmalloc)),
            ])
        }
        other => failed(format!("db {other} is not available on MongoDB.")),
    })
}

async fn run_replication(
    connection: &mut dyn MongoConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let status = match admin_command(
        connection,
        command_of(vec![
            ("replSetGetStatus", Val::Num(1.0)),
            ("maxTimeMS", max_time(Some(run))),
        ]),
    )
    .await
    {
        Ok(status) => status,
        // 76 NoReplicationEnabled, 94 NotYetInitialized, 59 on a mongos.
        Err(err) if matches!(err.mongo_code, Some(76 | 94 | 59)) => {
            return Ok(DiagnosticOutcome::Ok(vec![note(format!(
                "This server is not a replica set member with replication running ({}).",
                err.message
            ))]))
        }
        Err(err) => return Err(err),
    };
    let members: Vec<Obj> = status
        .get("members")
        .and_then(Val::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| entry.as_object().cloned())
        .collect();
    let primary_optime = members
        .iter()
        .find(|member| member.at("stateStr").as_str() == Some("PRIMARY"))
        .and_then(|primary| read_mongo_date(&primary.at("optimeDate")));
    let date_val = |ms: Option<f64>| ms.and_then(iso_from_millis).map_or(Val::Null, Val::Str);
    let rows = members
        .into_iter()
        .map(|member| {
            let optime = read_mongo_date(&member.at("optimeDate"));
            let lag = match (optime, primary_optime) {
                (Some(optime), Some(primary)) => {
                    Val::Num(js_round((primary - optime) / 1000.0).max(0.0))
                }
                _ => Val::Null,
            };
            member
                .with("optime", date_val(optime))
                .with("lag_seconds", lag)
        })
        .collect();
    Ok(DiagnosticOutcome::Ok(vec![
        fields(vec![
            field("set", status.at("set")),
            field("myState", status.at("myState")),
            field("term", status.at("term")),
            field("date", date_val(read_mongo_date(&status.at("date")))),
        ]),
        titled_table(
            "Members",
            vec![
                col("name"),
                col_as("stateStr", "state"),
                col("health"),
                col("uptime"),
                col("optime"),
                col("lag_seconds"),
                col_as("syncSourceHost", "sync_source"),
                col("pingMs"),
                col_as("lastHeartbeatMessage", "last_heartbeat_message"),
            ],
            rows,
            None,
        ),
    ]))
}

async fn run_collection_sizes(
    connection: &mut dyn MongoConnection,
    run: &DiagnosticRun<'_>,
    limit: u64,
) -> Result<DiagnosticOutcome, DbError> {
    let Some(database) = flag_string(run.command, "database") else {
        return Ok(failed(
            "db table-sizes on MongoDB needs --database NAME (db database-sizes lists them).",
        ));
    };
    let listed = connection
        .command(
            &database,
            command_of(vec![
                ("listCollections", Val::Num(1.0)),
                ("nameOnly", Val::Bool(true)),
                ("authorizedCollections", Val::Bool(true)),
                ("filter", obj(vec![("type", Val::Str("collection".into()))])),
                (
                    "cursor",
                    obj(vec![(
                        "batchSize",
                        Val::from(MONGO_TABLE_SIZES_MAX_COLLECTIONS as u64 + 1),
                    )]),
                ),
                ("maxTimeMS", max_time(Some(run))),
            ]),
        )
        .await?;
    let mut names: Vec<String> = first_batch(&listed)
        .iter()
        .map(|entry| entry.at("name").as_str().unwrap_or_default().to_string())
        .filter(|name| !name.is_empty() && !name.starts_with("system."))
        .collect();
    names.sort_by(|a, b| js_string_order(a, b));
    let considered: Vec<String> = names
        .iter()
        .take(MONGO_TABLE_SIZES_MAX_COLLECTIONS)
        .cloned()
        .collect();
    let mut rows: Vec<Obj> = Vec::new();
    for name in &considered {
        let reply = match connection
            .command(
                &database,
                command_of(vec![
                    ("aggregate", Val::Str(name.clone())),
                    (
                        "pipeline",
                        Val::Arr(vec![obj(vec![(
                            "$collStats",
                            obj(vec![("storageStats", Val::Obj(Obj::new()))]),
                        )])]),
                    ),
                    ("cursor", Val::Obj(Obj::new())),
                    ("maxTimeMS", max_time(Some(run))),
                ]),
            )
            .await
        {
            Ok(reply) => reply,
            // 26 NamespaceNotFound: dropped since it was listed.
            Err(err) if err.mongo_code == Some(26) => continue,
            Err(err) => return Err(err),
        };
        let stats = first_batch(&reply)
            .into_iter()
            .next()
            .unwrap_or_default()
            .object_at("storageStats");
        let storage = to_number(&stats.at("storageSize")).unwrap_or(0.0);
        let indexes = to_number(&stats.at("totalIndexSize")).unwrap_or(0.0);
        rows.push(
            Obj::new()
                .with("collection", Val::Str(name.clone()))
                .with("total_bytes", Val::Num(storage + indexes))
                .with(
                    "total",
                    Val::Str(format_bytes(&Val::Num(storage + indexes))),
                )
                .with("storage", Val::Str(format_bytes(&Val::Num(storage))))
                .with("indexes", Val::Str(format_bytes(&Val::Num(indexes))))
                .with("data", Val::Str(format_bytes(&stats.at("size"))))
                .with("documents", stats.at("count")),
        );
    }
    let total = |row: &Obj| to_number(&row.at("total_bytes")).unwrap_or(0.0);
    rows.sort_by(|a, b| {
        (total(b) - total(a))
            .partial_cmp(&0.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let (rows, more_note) = limit_rows(
        rows,
        limit,
        &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT})."),
    );
    let mut sections = with_note(
        vec![titled_table(
            &format!("Largest collections in {database}"),
            vec![
                col("collection"),
                col("total"),
                col("storage"),
                col("indexes"),
                col("data"),
                col("documents"),
            ],
            rows,
            Some(&format!(
                "Database {database} has no collections this login can see."
            )),
        )],
        more_note,
    );
    if names.len() > considered.len() {
        sections.push(note(format!(
            "Only the first {} of {} collections (by name) were measured.",
            considered.len(),
            names.len()
        )));
    }
    Ok(DiagnosticOutcome::Ok(sections))
}

async fn run_settings(
    connection: &mut dyn MongoConnection,
    name: Option<String>,
) -> Result<DiagnosticOutcome, DbError> {
    if let Some(name) = &name {
        if GENERIC_COMMAND_ARGUMENTS.contains(&name.as_str()) {
            return Ok(failed(format!(
                "\"{name}\" is an option of every MongoDB command, not a server parameter."
            )));
        }
    }
    let command = match &name {
        None => command_of(vec![("getParameter", Val::Str("*".into()))]),
        Some(name) => command_of(vec![
            ("getParameter", Val::Num(1.0)),
            (name.as_str(), Val::Num(1.0)),
        ]),
    };
    let reply = match admin_command(connection, command).await {
        Ok(reply) => reply,
        // 72 InvalidOptions: "no option found to get".
        Err(err) if name.is_some() && err.mongo_code == Some(72) => {
            return Ok(failed(format!(
            "MongoDB has no parameter named \"{}\" (db settings with no name prints every one).",
            name.unwrap_or_default()
        )))
        }
        Err(err) => return Err(err),
    };
    let mut parameters: Vec<(String, Val)> = reply
        .entries()
        .iter()
        .filter(|(key, _)| !REPLY_METADATA_KEYS.contains(&key.as_str()))
        .cloned()
        .collect();
    parameters.sort_by(|a, b| locale_compare(&a.0, &b.0));
    let total = parameters.len();
    let shown: Vec<(String, Val)> = parameters
        .into_iter()
        .filter(|(key, _)| !is_database_credential_setting_name(key))
        .collect();
    if let Some(name) = name {
        let Some((found, value)) = shown.into_iter().next() else {
            return Ok(failed(format!(
                "MongoDB has no parameter named \"{name}\"."
            )));
        };
        return Ok(DiagnosticOutcome::Ok(vec![fields(vec![
            field("name", found),
            field("value", value),
        ])]));
    }
    let hidden = total - shown.len();
    Ok(DiagnosticOutcome::Ok(vec![
        table(
            vec![col("name"), json_col("value")],
            shown
                .into_iter()
                .map(|(key, value)| Obj::new().with("name", Val::Str(key)).with("value", value))
                .collect(),
            None,
        ),
        note(format!("{hidden} credential parameter(s) are not shown.")),
    ]))
}

async fn run_info(
    connection: &mut dyn MongoConnection,
    run: &DiagnosticRun<'_>,
    section: Option<String>,
) -> Result<DiagnosticOutcome, DbError> {
    let status = admin_command(
        connection,
        command_of(vec![
            ("serverStatus", Val::Num(1.0)),
            ("maxTimeMS", max_time(Some(run))),
        ]),
    )
    .await?;
    if let Some(section) = section {
        let Some(value) = status.get(&section) else {
            return Ok(failed(format!(
                "serverStatus on this server has no section \"{section}\" (db info with no section lists the ones it has)."
            )));
        };
        return Ok(DiagnosticOutcome::Ok(vec![OutputSection::Json {
            title: Some(section),
            value: value.clone(),
        }]));
    }
    let mut overview = Obj::new();
    let mut omitted: Vec<String> = Vec::new();
    for (key, value) in status.entries() {
        if REPLY_METADATA_KEYS.contains(&key.as_str()) {
            continue;
        }
        if super::value::utf16_len(&js_json(value, None)) <= MONGO_INFO_OVERVIEW_SECTION_CHARS {
            overview.insert(key.clone(), value.clone());
        } else {
            omitted.push(key.clone());
        }
    }
    let mut sections = vec![OutputSection::Json {
        title: Some("serverStatus (overview)".to_string()),
        value: Val::Obj(overview),
    }];
    if !omitted.is_empty() {
        sections.push(note(format!(
            "Left out of the overview for size: {}. db info SECTION prints one of them.",
            omitted.join(", ")
        )));
    }
    Ok(DiagnosticOutcome::Ok(sections))
}

// ---- The write --------------------------------------------------------------------------------

async fn run_kill_op(
    connection: &mut dyn MongoConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let Some(opid) = session_id_of(run.command) else {
        return Ok(refused_by_agent(format!(
            "\"{}\" is not a MongoDB operation id.",
            argument_text(run.command)
        )));
    };
    let own = hello(connection).await?;
    let own_connection_id = to_number(&own.at("connectionId"));
    // Every operation, the agent's own included, to recognise them.
    let reply = admin_command(
        connection,
        command_of(vec![
            ("aggregate", Val::Num(1.0)),
            (
                "pipeline",
                Val::Arr(vec![
                    obj(vec![(
                        "$currentOp",
                        obj(vec![
                            ("allUsers", Val::Bool(true)),
                            ("idleConnections", Val::Bool(true)),
                        ]),
                    )]),
                    obj(vec![("$match", obj(vec![("opid", num(opid))]))]),
                    obj(vec![("$limit", Val::Num(1.0))]),
                    obj(vec![("$project", projection(OPERATION_PROJECTION_KEYS))]),
                ]),
            ),
            ("cursor", obj(vec![("batchSize", Val::Num(1.0))])),
            ("maxTimeMS", max_time(Some(run))),
        ]),
    )
    .await?;
    let Some(target) = first_batch(&reply).into_iter().next() else {
        return Ok(not_run(format!(
            "MongoDB has no operation {opid} (it may have finished already). Run db sessions to see the current ones; nothing was changed."
        )));
    };
    let own_connection =
        own_connection_id.is_some_and(|own| to_number(&target.at("connectionId")) == Some(own));
    if target.at("appName").as_str() == Some(DATABASE_AI_AGENT_APPLICATION_NAME) || own_connection {
        return Ok(refused_by_agent(format!(
            "operation {opid} belongs to the Database AI agent's own connection (session:{opid}); it never kills its own operations."
        )));
    }
    let desc = target.at("desc").as_str().unwrap_or_default().to_string();
    let is_client = desc
        .strip_prefix("conn")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    if !is_client {
        return Ok(refused_by_agent(format!(
            "operation {opid} is an internal MongoDB operation ({}), not a client's: db cancel-query only kills client operations.",
            if desc.is_empty() { "no client connection" } else { &desc }
        )));
    }
    if !target.at("active").is_true() {
        return Ok(not_run(format!(
            "Operation {opid} is not running (its connection is idle): there is nothing to cancel, so nothing was changed."
        )));
    }
    admin_command(
        connection,
        command_of(vec![("killOp", Val::Num(1.0)), ("op", num(opid))]),
    )
    .await?;
    let shape = match target.get("command") {
        None => String::new(),
        Some(command) => js_json(&mongo_command_shape(command, 0), None),
    };
    let target_section = titled_fields(
        "The operation, before",
        vec![
            field("opid", target.at("opid")),
            field("op", target.at("op")),
            field("ns", target.at("ns")),
            field("secs_running", target.at("secs_running")),
            field("client", target.at("client")),
            field("appName", target.at("appName")),
            field("user", operation_user(&target)),
            field("command", Val::Str(shape)),
        ],
    );
    (run.sleep)(run.settle_ms).await;
    let after = first_batch(
        &admin_command(
            connection,
            command_of(vec![
                ("aggregate", Val::Num(1.0)),
                (
                    "pipeline",
                    Val::Arr(vec![
                        obj(vec![(
                            "$currentOp",
                            obj(vec![("allUsers", Val::Bool(true))]),
                        )]),
                        obj(vec![("$match", obj(vec![("opid", num(opid))]))]),
                        obj(vec![("$limit", Val::Num(1.0))]),
                        obj(vec![(
                            "$project",
                            projection(&["opid", "active", "killPending"]),
                        )]),
                    ]),
                ),
                ("cursor", obj(vec![("batchSize", Val::Num(1.0))])),
                ("maxTimeMS", max_time(Some(run))),
            ]),
        )
        .await?,
    );
    let now = after.into_iter().next();
    Ok(DiagnosticOutcome::Ok(vec![
        note(format!(
            "Asked MongoDB to kill operation {opid} (killOp). Its connection stays open; the client sees the operation fail."
        )),
        target_section,
        note(match now {
            Some(now) => format!(
                "Operation {opid} is still listed{}: it stops at its next interrupt check.",
                if now.at("killPending").is_true() {
                    " (kill pending)"
                } else {
                    ""
                }
            ),
            None => format!("Operation {opid} is gone."),
        }),
    ]))
}

/// `runMongoDiagnostic`.
pub async fn run_mongo_diagnostic(
    connection: &mut dyn MongoConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    if run.command.operation.name == "cancel-query" {
        run_kill_op(connection, run).await
    } else {
        run_read(connection, run).await
    }
}

/// `probeMongo`: ping, the build's version, the server's role.
pub async fn probe_mongo(connection: &mut dyn MongoConnection) -> Result<EngineProbe, DbError> {
    admin_command(connection, command_of(vec![("ping", Val::Num(1.0))])).await?;
    let build = admin_command(connection, command_of(vec![("buildInfo", Val::Num(1.0))])).await?;
    let role = hello(connection).await?;
    let version = build.at("version").as_str().map(str::to_string);
    Ok(EngineProbe {
        tool_version: Some(match &version {
            Some(version) => format!("MongoDB {version}"),
            None => "MongoDB".to_string(),
        }),
        details: vec![
            ("serverVersion".to_string(), Val::from(version)),
            (
                "replicaSet".to_string(),
                role.at("setName")
                    .as_str()
                    .map_or(Val::Null, |name| Val::Str(name.to_string())),
            ),
            (
                "writablePrimary".to_string(),
                Val::Bool(role.at("isWritablePrimary").is_true()),
            ),
        ],
    })
}

/// `describeMongoError`: MongoDB's error codes -> what an operator should change.
pub fn describe_mongo_error(
    err: &DbError,
    username: &str,
    credential_source: &str,
) -> Option<String> {
    let message = &err.message;
    Some(match err.mongo_code? {
        18 => format!("MongoDB refused the login \"{username}\" ({message}). Check {credential_source}, and ONEUPTIME_AI_DATABASE_NAME if the user is defined in a database other than admin."),
        13 => format!("The login \"{}\" lacks a privilege this needs ({message}). Grant it the clusterMonitor role for reads, and a role with the killop action (hostManager, or a custom role on the cluster resource) to cancel operations.", if username.is_empty() { "(none)" } else { username }),
        50 => format!("MongoDB stopped the command: it ran longer than the command's time budget ({message})."),
        59 => format!("This MongoDB server does not have that command ({message})."),
        11600 | 91 => format!("MongoDB is shutting down ({message})."),
        _ => return None,
    })
}
