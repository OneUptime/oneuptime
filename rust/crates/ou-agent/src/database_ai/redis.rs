//! The db catalog on Redis and its drop-ins (Valkey, KeyDB, Dragonfly) (Node's
//! `Executors/Database/RedisDiagnostics.ts`). Every operation is a fixed list of read commands -
//! `PING`, `INFO`, `CLIENT ID` / `LIST`, `CONFIG GET`, `SLOWLOG GET`, `MEMORY STATS`, `DBSIZE` -
//! with the catalog's typed values as separate arguments (a setting name, a row count, an INFO
//! section from a fixed list), never a command the model wrote. Redis has no read-only session;
//! the read-only guarantee is that no other command is ever sent.
//!
//! The one write, terminate-session (`CLIENT KILL ID <id>`), first looks up the agent's own
//! client id (`CLIENT ID`) and the target (`CLIENT LIST ID`), and never kills the agent's own
//! connection, another connection of this agent, a replication link (flags M or S) or a client
//! that is not there. Then it looks again, so the output says what the kill did. Redis has no
//! running statement to cancel: cancel-query is not in its catalog.
//!
//! `SLOWLOG` arguments print as a JSON array, so the output redactor masks AUTH secrets and the
//! values of data-writing commands in place; `CONFIG GET` never prints a credential setting
//! (requirepass, masterauth, ...), whatever it is asked.

use super::drivers::RedisConnection;
use super::output::{
    col, col_as, field, fields, json_col, limit_rows, note, table, titled_fields, titled_table,
    OutputColumn, OutputField, OutputSection,
};
use super::types::{
    argument_string, argument_text, failed, failed_with, flag_integer, flag_string, not_run,
    refused_by_agent, session_id_of, DbError, DiagnosticOutcome, DiagnosticRun, EngineProbe,
    DATABASE_AI_AGENT_APPLICATION_NAME,
};
use super::value::{iso_from_millis, js_to_fixed, locale_compare, to_number, Obj, Val};
use ou_command_redaction::database::redact_redis_command_arguments;
use ou_resource_policy::database::{
    is_database_credential_setting_name, DATABASE_DEFAULT_ROW_LIMIT, DATABASE_MAX_ROW_LIMIT,
};

/// A client's flags that make it part of replication, not a client session.
const REPLICATION_FLAGS: &[char] = &['M', 'S'];

const VERSION_FIELDS: &[&str] = &[
    "server_name",
    "redis_version",
    "valkey_version",
    "dragonfly_version",
    "redis_mode",
    "server_mode",
    "os",
    "arch_bits",
    "tcp_port",
    "uptime_in_seconds",
    "uptime_in_days",
    "executable",
    "config_file",
];

fn client_columns() -> Vec<OutputColumn> {
    vec![
        col("id"),
        col_as("addr", "address"),
        col("name"),
        col("user"),
        col("db"),
        col_as("age", "age_s"),
        col_as("idle", "idle_s"),
        col("flags"),
        col_as("cmd", "last_command"),
    ]
}

/// INFO's text as its sections, each its fields in order (sections lowercased).
pub type RedisInfo = Vec<(String, Vec<(String, String)>)>;

/// `parseRedisInfo`.
pub fn parse_redis_info(text: &str) -> RedisInfo {
    let mut info: RedisInfo = Vec::new();
    let mut section = "default".to_string();
    for raw in text.split('\n') {
        let line = super::value::js_trim(raw.strip_suffix('\r').unwrap_or(raw));
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('#') {
            let name = super::value::js_trim(name).to_lowercase();
            section = if name.is_empty() {
                "default".to_string()
            } else {
                name
            };
            continue;
        }
        if let Some(colon) = line.find(':').filter(|colon| *colon > 0) {
            let (name, value) = (&line[..colon], &line[colon + 1..]);
            let fields = match info.iter_mut().find(|(known, _)| *known == section) {
                Some((_, fields)) => fields,
                None => {
                    info.push((section.clone(), Vec::new()));
                    match info.last_mut() {
                        Some((_, fields)) => fields,
                        None => continue,
                    }
                }
            };
            match fields.iter_mut().find(|(known, _)| known == name) {
                Some(entry) => entry.1 = value.to_string(),
                None => fields.push((name.to_string(), value.to_string())),
            }
        }
    }
    info
}

fn section_of<'a>(info: &'a RedisInfo, name: &str) -> &'a [(String, String)] {
    info.iter()
        .find(|(known, _)| known == name)
        .map_or(&[], |(_, fields)| fields.as_slice())
}

/// `infoField`: one field of any section.
fn info_field(info: &RedisInfo, name: &str) -> Option<String> {
    info.iter().find_map(|(_, fields)| {
        fields
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.clone())
    })
}

/// `parseRedisClientList`: one client per line, space-separated name=value pairs.
pub fn parse_redis_client_list(text: &str) -> Vec<Obj> {
    let mut clients = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if super::value::js_trim(line).is_empty() {
            continue;
        }
        let mut client = Obj::new();
        for pair in super::value::js_trim(line).split(' ') {
            if let Some(equals) = pair.find('=').filter(|equals| *equals > 0) {
                client.insert(&pair[..equals], Val::Str(pair[equals + 1..].to_string()));
            }
        }
        if client.at("id").is_truthy() {
            clients.push(client);
        }
    }
    clients
}

/// `redisPairs`: a flat `[name, value, name, value, ...]` reply as pairs.
pub fn redis_pairs(reply: &Val) -> Vec<(String, Val)> {
    match reply {
        Val::Arr(items) => items
            .chunks(2)
            .filter(|pair| pair.len() == 2)
            .map(|pair| (pair[0].text(), pair[1].clone()))
            .collect(),
        Val::Obj(object) => object.entries().to_vec(),
        _ => Vec::new(),
    }
}

/// `MEMORY STATS`' nested replies flattened: `db.0.overhead.hashtable.main`.
fn flatten_pairs(reply: &Val, prefix: &str, out: &mut Vec<OutputField>) {
    for (name, value) in redis_pairs(reply) {
        let key = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}.{name}")
        };
        if matches!(value, Val::Arr(_)) {
            flatten_pairs(&value, &key, out);
        } else {
            out.push(field(&key, value));
        }
    }
}

fn fields_of(fields: &[(String, String)]) -> Vec<OutputField> {
    fields
        .iter()
        .map(|(name, value)| field(name, value.clone()))
        .collect()
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_string()).collect()
}

async fn info(
    connection: &mut dyn RedisConnection,
    section: Option<&str>,
) -> Result<(String, RedisInfo), DbError> {
    let args = section
        .map(|section| vec![section.to_string()])
        .unwrap_or_default();
    let text = connection.command("INFO", &args).await?.text();
    let parsed = parse_redis_info(&text);
    Ok((text, parsed))
}

async fn own_client_id(connection: &mut dyn RedisConnection) -> Result<Option<f64>, DbError> {
    Ok(to_number(
        &connection.command("CLIENT", &strings(&["ID"])).await?,
    ))
}

async fn client_list(connection: &mut dyn RedisConnection) -> Result<Vec<Obj>, DbError> {
    Ok(parse_redis_client_list(
        &connection
            .command("CLIENT", &strings(&["LIST"]))
            .await?
            .text(),
    ))
}

/// `findClient`: one client by id - `CLIENT LIST ID` (Redis 6.2+), else the whole list.
async fn find_client(
    connection: &mut dyn RedisConnection,
    id: u64,
) -> Result<Option<Obj>, DbError> {
    let clients = match connection
        .command(
            "CLIENT",
            &["LIST".to_string(), "ID".to_string(), id.to_string()],
        )
        .await
    {
        Ok(reply) => parse_redis_client_list(&reply.text()),
        Err(err) => {
            // An older server without CLIENT LIST ID answers "ERR syntax error".
            let message = err.message.to_lowercase();
            if !(message.contains("syntax")
                || message.contains("wrong number")
                || message.contains("unknown"))
            {
                return Err(err);
            }
            client_list(connection).await?
        }
    };
    Ok(clients
        .into_iter()
        .find(|client| client.at("id").as_str() == Some(id.to_string().as_str())))
}

fn number_or_zero(value: &Val) -> f64 {
    to_number(value).unwrap_or(0.0)
}

// ---- Reads ------------------------------------------------------------------------------------

async fn run_read(
    connection: &mut dyn RedisConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let command = run.command;
    let server_name = run.settings.server_name.as_str();
    Ok(match command.operation.name {
        "ping" => {
            let reply = connection.command("PING", &[]).await?;
            DiagnosticOutcome::Ok(vec![fields(vec![field(
                "status",
                format!("ok ({server_name} answered PING with {})", reply.text()),
            )])])
        }
        "version" => {
            let (_, parsed) = info(connection, Some("server")).await?;
            let server = section_of(&parsed, "server");
            DiagnosticOutcome::Ok(vec![fields(
                VERSION_FIELDS
                    .iter()
                    .filter_map(|name| {
                        server
                            .iter()
                            .find(|(known, _)| known == name)
                            .map(|(_, value)| field(name, value.clone()))
                    })
                    .collect(),
            )])
        }
        "sessions" => {
            let limit = flag_integer(command, "limit", DATABASE_DEFAULT_ROW_LIMIT);
            let user = flag_string(command, "user");
            let database = flag_string(command, "database");
            let own = own_client_id(connection).await?;
            let own_text = own.map_or_else(|| "null".to_string(), super::value::js_number_text);
            let mut clients: Vec<Obj> = client_list(connection)
                .await?
                .into_iter()
                .filter(|client| {
                    client.at("id").as_str() != Some(own_text.as_str())
                        && user
                            .as_ref()
                            .is_none_or(|user| client.at("user").as_str() == Some(user.as_str()))
                        && database
                            .as_ref()
                            .is_none_or(|db| client.at("db").as_str() == Some(db.as_str()))
                })
                .collect();
            clients.sort_by(|a, b| {
                let by_idle = number_or_zero(&a.at("idle")) - number_or_zero(&b.at("idle"));
                let by_id = number_or_zero(&a.at("id")) - number_or_zero(&b.at("id"));
                let difference = if by_idle != 0.0 { by_idle } else { by_id };
                difference
                    .partial_cmp(&0.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let (rows, more) = limit_rows(
                clients,
                limit,
                &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT}) or narrow with --user or --database."),
            );
            let mut sections = vec![table(
                client_columns(),
                rows,
                Some("No clients match (the agent's own connection is not listed)."),
            )];
            sections.extend(more);
            DiagnosticOutcome::Ok(sections)
        }
        "replication" => {
            let (_, parsed) = info(connection, Some("replication")).await?;
            DiagnosticOutcome::Ok(vec![fields(fields_of(section_of(&parsed, "replication")))])
        }
        "connections" => {
            let (_, parsed) = info(connection, Some("clients")).await?;
            let mut shown = fields_of(section_of(&parsed, "clients"));
            if info_field(&parsed, "maxclients").is_none_or(|value| value.is_empty()) {
                // Older servers leave maxclients out of INFO; CONFIG GET has it.
                match connection
                    .command("CONFIG", &strings(&["GET", "maxclients"]))
                    .await
                {
                    Ok(reply) => {
                        if let Some((_, value)) = redis_pairs(&reply).into_iter().next() {
                            shown.push(field("maxclients", value));
                        }
                    }
                    Err(_) => shown.push(field(
                        "maxclients",
                        "(unknown: this user may not run CONFIG GET)",
                    )),
                }
            }
            let mut groups: Vec<(String, String, u64)> = Vec::new();
            for client in client_list(connection).await? {
                let user = client.at("user").as_str().unwrap_or_default().to_string();
                let db = client.at("db").as_str().unwrap_or_default().to_string();
                match groups
                    .iter_mut()
                    .find(|(known_user, known_db, _)| *known_user == user && *known_db == db)
                {
                    Some(group) => group.2 += 1,
                    None => groups.push((user, db, 1)),
                }
            }
            groups.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| locale_compare(&a.0, &b.0)));
            let rows = groups
                .into_iter()
                .take(usize::try_from(DATABASE_MAX_ROW_LIMIT).unwrap_or(usize::MAX))
                .map(|(user, db, count)| {
                    Obj::new()
                        .with("user", Val::Str(user))
                        .with("db", Val::Str(db))
                        .with("connections", Val::from(count))
                })
                .collect();
            DiagnosticOutcome::Ok(vec![
                fields(shown),
                titled_table(
                    "Clients by user and database",
                    vec![col("user"), col("db"), col("connections")],
                    rows,
                    None,
                ),
            ])
        }
        "settings" => run_settings(connection, argument_string(command), server_name).await?,
        "slowlog" => {
            let limit = flag_integer(command, "limit", 20);
            let reply = connection
                .command("SLOWLOG", &["GET".to_string(), limit.to_string()])
                .await?;
            let rows = reply
                .as_array()
                .unwrap_or_default()
                .iter()
                .map(|entry| {
                    let parts = entry.as_array().unwrap_or_default();
                    let part = |index: usize| parts.get(index).cloned().unwrap_or(Val::Null);
                    let at = to_number(&part(1));
                    let micros = to_number(&part(2));
                    // AUTH secrets and written values masked HERE, before the table cuts the
                    // cell (a value cut open is one the output redactor can no longer see); as
                    // a JSON array, so the redactor masks it again all the same.
                    let command = match part(3) {
                        Val::Arr(args) => {
                            let words: Vec<String> = args.iter().map(Val::text).collect();
                            Val::Str(super::value::js_json(
                                &Val::Arr(
                                    redact_redis_command_arguments(&words)
                                        .into_iter()
                                        .map(Val::Str)
                                        .collect(),
                                ),
                                None,
                            ))
                        }
                        _ => Val::Null,
                    };
                    Obj::new()
                        .with("id", part(0))
                        .with(
                            "time",
                            at.and_then(|at| iso_from_millis(at * 1000.0))
                                .map_or(Val::Null, Val::Str),
                        )
                        .with(
                            "duration_ms",
                            micros.map_or(Val::Null, |micros| {
                                Val::Str(js_to_fixed(micros / 1000.0, 3))
                            }),
                        )
                        .with("client", part(4))
                        .with("name", part(5))
                        .with("command", command)
                })
                .collect();
            DiagnosticOutcome::Ok(vec![titled_table(
                "Most recent slow commands (SLOWLOG GET)",
                vec![
                    col("id"),
                    col("time"),
                    col("duration_ms"),
                    col("client"),
                    col("name"),
                    json_col("command"),
                ],
                rows,
                Some("The slow log is empty."),
            )])
        }
        "info" => {
            let section = argument_string(command);
            let (text, _) = info(connection, section.as_deref()).await?;
            DiagnosticOutcome::Ok(vec![OutputSection::Text { title: None, text }])
        }
        "memory" => {
            let (_, parsed) = info(connection, Some("memory")).await?;
            let mut sections = vec![fields(fields_of(section_of(&parsed, "memory")))];
            match connection.command("MEMORY", &strings(&["STATS"])).await {
                Ok(reply) => {
                    let mut stats = Vec::new();
                    flatten_pairs(&reply, "", &mut stats);
                    sections.push(titled_fields("MEMORY STATS", stats));
                }
                Err(err) => sections.push(note(format!(
                    "MEMORY STATS is not available here ({}).",
                    err.message
                ))),
            }
            DiagnosticOutcome::Ok(sections)
        }
        "keyspace" => {
            let (_, parsed) = info(connection, Some("keyspace")).await?;
            let rows = section_of(&parsed, "keyspace")
                .iter()
                .map(|(db, value)| {
                    let mut stats: Vec<(String, String)> = Vec::new();
                    for pair in value.split(',') {
                        if let Some(equals) = pair.find('=').filter(|equals| *equals > 0) {
                            stats
                                .push((pair[..equals].to_string(), pair[equals + 1..].to_string()));
                        }
                    }
                    let stat = |name: &str| {
                        stats
                            .iter()
                            .rev()
                            .find(|(known, _)| known == name)
                            .map_or(Val::Null, |(_, value)| Val::Str(value.clone()))
                    };
                    Obj::new()
                        .with("db", Val::Str(db.clone()))
                        .with("keys", stat("keys"))
                        .with("expires", stat("expires"))
                        .with("avg_ttl_ms", stat("avg_ttl"))
                })
                .collect();
            let size = connection.command("DBSIZE", &[]).await?;
            DiagnosticOutcome::Ok(vec![
                table(
                    vec![col("db"), col("keys"), col("expires"), col("avg_ttl_ms")],
                    rows,
                    Some("Every database is empty."),
                ),
                note(format!(
                    "DBSIZE of db0 (the database the agent connects to): {} keys.",
                    size.text()
                )),
            ])
        }
        other => failed(format!("db {other} is not available on {server_name}.")),
    })
}

async fn run_settings(
    connection: &mut dyn RedisConnection,
    name: Option<String>,
    server_name: &str,
) -> Result<DiagnosticOutcome, DbError> {
    let pattern = name.clone().unwrap_or_else(|| "*".to_string());
    let pairs = redis_pairs(
        &connection
            .command("CONFIG", &["GET".to_string(), pattern])
            .await?,
    );
    let total = pairs.len();
    let mut shown: Vec<(String, Val)> = pairs
        .into_iter()
        .filter(|(setting, _)| !is_database_credential_setting_name(setting))
        .collect();
    shown.sort_by(|a, b| locale_compare(&a.0, &b.0));
    if let Some(name) = name {
        let Some((found, value)) = shown.into_iter().next() else {
            return Ok(failed(format!(
                "{server_name} has no parameter named \"{name}\" (db settings with no name prints every one)."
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
            vec![col("name"), col("value")],
            shown
                .into_iter()
                .map(|(setting, value)| {
                    Obj::new()
                        .with("name", Val::Str(setting))
                        .with("value", value)
                })
                .collect(),
            None,
        ),
        note(format!("{hidden} credential parameter(s) are not shown.")),
    ]))
}

// ---- The write --------------------------------------------------------------------------------

async fn run_terminate(
    connection: &mut dyn RedisConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let server_name = &run.settings.server_name;
    let Some(id) = session_id_of(run.command) else {
        return Ok(refused_by_agent(format!(
            "\"{}\" is not a Redis client id.",
            argument_text(run.command)
        )));
    };
    if own_client_id(connection).await? == Some(id as f64) {
        return Ok(refused_by_agent(format!(
            "client {id} is the agent's own connection (session:{id}); it never kills itself."
        )));
    }
    let Some(target) = find_client(connection, id).await? else {
        return Ok(not_run(format!(
            "{server_name} has no client with id {id} (it may have disconnected already). Run db sessions to see the current ones; nothing was changed."
        )));
    };
    if target.at("name").as_str() == Some(DATABASE_AI_AGENT_APPLICATION_NAME) {
        return Ok(refused_by_agent(format!(
            "client {id} is another connection of the Database AI agent ({DATABASE_AI_AGENT_APPLICATION_NAME}); it never kills its own connections."
        )));
    }
    let flags = target.at("flags").as_str().unwrap_or_default().to_string();
    if flags.contains(REPLICATION_FLAGS) {
        return Ok(refused_by_agent(format!(
            "client {id} is a replication link (flags={flags}), not a client session: db terminate-session never breaks replication."
        )));
    }
    let killed = to_number(
        &connection
            .command(
                "CLIENT",
                &["KILL".to_string(), "ID".to_string(), id.to_string()],
            )
            .await?,
    );
    let target_section = titled_fields(
        "The client, before",
        client_columns()
            .into_iter()
            .map(|column| {
                field(
                    column.header.as_deref().unwrap_or(&column.key),
                    target.at(&column.key),
                )
            })
            .collect(),
    );
    if killed.is_none_or(|killed| killed == 0.0) {
        return Ok(failed_with(
            format!(
                "{server_name} disconnected no client: client {id} ended before the kill arrived."
            ),
            vec![target_section],
        ));
    }
    (run.sleep)(run.settle_ms).await;
    let after = find_client(connection, id).await?;
    Ok(DiagnosticOutcome::Ok(vec![
        note(format!(
            "Disconnected client {id} (CLIENT KILL ID). A client that reconnects gets a new id."
        )),
        target_section,
        note(if after.is_some() {
            format!("Client {id} is still listed; {server_name} may take a moment to close it.")
        } else {
            format!("Client {id} is gone.")
        }),
    ]))
}

/// `runRedisDiagnostic`.
pub async fn run_redis_diagnostic(
    connection: &mut dyn RedisConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    if run.command.operation.name == "terminate-session" {
        run_terminate(connection, run).await
    } else {
        run_read(connection, run).await
    }
}

/// `probeRedis`: PING, then the version INFO gives (a user without INFO still answers PING).
pub async fn probe_redis(
    connection: &mut dyn RedisConnection,
    server_name: &str,
) -> Result<EngineProbe, DbError> {
    connection.command("PING", &[]).await?;
    let parsed = info(connection, Some("server"))
        .await
        .map(|(_, parsed)| parsed)
        .unwrap_or_default();
    let non_empty = |name: &str| info_field(&parsed, name).filter(|value| !value.is_empty());
    let version = non_empty("valkey_version")
        .or_else(|| non_empty("dragonfly_version"))
        .or_else(|| non_empty("redis_version"));
    Ok(EngineProbe {
        tool_version: Some(match &version {
            Some(version) => format!("{server_name} {version}"),
            None => server_name.to_string(),
        }),
        details: vec![
            ("serverVersion".to_string(), Val::from(version)),
            (
                "redisMode".to_string(),
                Val::from(non_empty("redis_mode").or_else(|| non_empty("server_mode"))),
            ),
        ],
    })
}

/// `describeRedisError`: a Redis error's words -> what an operator should change.
pub fn describe_redis_error(
    err: &DbError,
    username: &str,
    credential_source: &str,
    server_name: &str,
) -> Option<String> {
    let message = &err.message;
    let upper = message.to_ascii_uppercase();
    let lower = message.to_lowercase();
    if upper.starts_with("NOAUTH") {
        return Some(format!(
            "{server_name} needs a password ({message}). Set {credential_source}."
        ));
    }
    if upper.contains("WRONGPASS")
        || lower.contains("invalid username-password")
        || lower.contains("invalid password")
    {
        let user = if username.is_empty() {
            String::new()
        } else {
            format!(" \"{username}\"")
        };
        return Some(format!(
            "{server_name} refused the login{user} ({message}). Check {credential_source}."
        ));
    }
    if upper.starts_with("NOPERM") {
        return Some(format!("The {server_name} user may not run this command ({message}). Allow it in the user's ACL: +ping +info +client|id +client|list +config|get +slowlog|get +memory|stats +dbsize for reads, and +client|kill to end sessions."));
    }
    if lower.contains("unknown command") || lower.contains("unknown subcommand") {
        return Some(format!(
            "This {server_name} server does not have that command ({message})."
        ));
    }
    if upper.starts_with("LOADING") {
        return Some(format!(
            "{server_name} is loading its dataset into memory and does not answer yet ({message})."
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_and_the_client_list_read_as_node_read_them() {
        let info = parse_redis_info(
            "# Server\r\nredis_version:7.2.4\r\nredis_mode:standalone\r\n\r\n# Clients\r\nconnected_clients:3\r\nmaxclients:10000\r\n",
        );
        assert_eq!(section_of(&info, "server").len(), 2);
        assert_eq!(info_field(&info, "maxclients").as_deref(), Some("10000"));
        let clients = parse_redis_client_list(
            "id=7 addr=10.0.0.5:51234 name= age=12 idle=0 flags=N db=0 cmd=client|list user=default\nid=9 addr=10.0.0.6:4000 flags=S db=0\n",
        );
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0].at("cmd"), Val::Str("client|list".into()));
        assert_eq!(clients[0].at("name"), Val::Str(String::new()));
        assert_eq!(
            redis_pairs(&Val::Arr(vec![
                Val::Str("maxmemory".into()),
                Val::Str("0".into()),
                Val::Str("dangling".into())
            ])),
            vec![("maxmemory".to_string(), Val::Str("0".into()))]
        );
    }
}
