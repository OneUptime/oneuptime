//! The databases services call, from the grouped rows of their `CLIENT` spans
//! (`DatabaseEndpointDiscovery.ts`): each row goes through the resolver ingest keys the
//! spans with ([`call_target`]), so the endpoint a database is found or made under is the one
//! whose key its calls carry. Pure: the query and the rows it writes are the job's.

use super::endpoint::{
    cluster_host, is_ip_literal, server_display_name, CallerContext, DatabaseEndpoint, Named,
    Scope, INSTANCE_NAME_ATTRIBUTE,
};
use super::resolver::call_target;
use super::system::{family_of, is_auto_creatable, more_specific};
use super::text::trim;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// `DEFAULT_DATABASE_SERVER_MIN_CALLS`: the calls an endpoint needs in one window before
/// its spans make a database of it.
pub const DEFAULT_MIN_CALLS: u64 = 10;

/// One grouped row of the query (`DatabaseEndpointRow`): an engine, an address, a port and
/// an instance as the spans wrote them, with as much of the caller as changes what the
/// address means.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndpointRow {
    /// The first engine attribute the spans held.
    pub system: String,
    /// The first address attribute.
    pub address: String,
    /// The first port attribute.
    pub port: String,
    /// The SQL Server instance named beside the address.
    pub instance: String,
    /// The caller's namespace, when the address needs it.
    pub caller_namespace: String,
    /// Whether the caller runs in Kubernetes, when only that matters.
    pub caller_in_kubernetes: bool,
    /// The caller's cluster, when the address needs it.
    pub caller_cluster: String,
    /// The queries made (never the connection spans around them).
    pub calls: u64,
}

/// `toCount`: a count as ClickHouse answers it (a number, or a string for a `UInt64`); zero
/// for anything else.
fn count_of(value: &Value) -> u64 {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => trim(text).parse::<f64>().ok(),
        _ => None,
    };
    number
        .map(f64::round)
        .filter(|count| count.is_finite() && *count > 0.0)
        // A count past u64's range is still a count: the cast saturates.
        .map_or(0, |count| count as u64)
}

/// The text of a column, a number written as JavaScript writes it.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// `isFlagSet`.
fn is_flag_set(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() == Some(1.0),
        Value::String(text) => text == "1" || text == "true",
        _ => false,
    }
}

impl EndpointRow {
    /// A row as the query's JSON answers it.
    pub fn of_json(row: &Value) -> Self {
        Self {
            system: text_of(&row["dbSystem"]),
            address: text_of(&row["serverAddress"]),
            port: text_of(&row["serverPort"]),
            instance: text_of(&row["dbInstance"]),
            caller_namespace: text_of(&row["callerNamespace"]),
            caller_in_kubernetes: is_flag_set(&row["callerInKubernetes"]),
            caller_cluster: text_of(&row["callerCluster"]),
            calls: count_of(&row["callCount"]),
        }
    }
}

/// One database the rows name (`DiscoveredDatabaseEndpoint`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredEndpoint {
    /// Its engine.
    pub system: String,
    /// The endpoint it is found or made under.
    pub endpoint: DatabaseEndpoint,
    /// Whether that endpoint means one database everywhere.
    pub scope: Scope,
    /// The queries it was sent, its siblings' included.
    pub calls: u64,
    /// The other members of its managed cluster the rows named, which become aliases of its
    /// row and never rows of their own.
    pub siblings: Vec<DatabaseEndpoint>,
    /// What a row made for a managed cluster is called: the cluster's name.
    pub display_name: Option<String>,
}

impl DiscoveredEndpoint {
    /// `getDiscoveredDatabaseEndpoints`: the endpoint it is found under, then its siblings.
    pub fn endpoints(&self) -> Vec<&DatabaseEndpoint> {
        std::iter::once(&self.endpoint)
            .chain(self.siblings.iter())
            .collect()
    }

    /// `isDatabaseEndpointAutoCreateCandidate`: whether its spans may make a row for it on
    /// their own: an endpoint that means one database everywhere, named by host and not by
    /// an address, on a port a server listens on rather than a client's own, of an engine
    /// an address says which database it is of, and called `min_calls` times in the window.
    pub fn may_create(&self, min_calls: u64) -> bool {
        self.scope == Scope::Global
            && !is_ip_literal(&self.endpoint.host)
            && !self.endpoint.is_client_socket(&self.system)
            && is_auto_creatable(&self.system)
            && self.calls >= min_calls
    }
}

/// The calls rows sent one endpoint, by engine.
#[derive(Debug, Clone)]
struct EndpointCalls {
    key: String,
    endpoint: DatabaseEndpoint,
    scope: Scope,
    calls: u64,
    calls_by_system: BTreeMap<String, u64>,
}

/// `foldSystemsByFamily` then `pickSystem`: the engine an endpoint is recorded under. The
/// engines of one family are one database seen by clients that tell it apart or not, so
/// the most specific one named wins, the busiest first; between families, which only a
/// misreport makes, an engine that may make a row wins, then the busiest family, then the
/// name.
fn pick_system(calls_by_system: &BTreeMap<String, u64>) -> String {
    let mut families: BTreeMap<String, Vec<(&String, u64)>> = BTreeMap::new();
    for (system, calls) in calls_by_system {
        let family = family_of(system).unwrap_or_else(|| system.clone());
        families.entry(family).or_default().push((system, *calls));
    }
    let mut best: Option<(String, bool, u64)> = None;
    for members in families.values_mut() {
        members.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let mut system = String::new();
        let mut calls = 0;
        for (member, member_calls) in members.iter() {
            system = more_specific(&system, member).unwrap_or_else(|| (*member).clone());
            calls += member_calls;
        }
        let creatable = is_auto_creatable(&system);
        let is_better = best
            .as_ref()
            .is_none_or(|(best_system, best_creatable, best_calls)| {
                (creatable && !best_creatable)
                    || (creatable == *best_creatable
                        && (calls > *best_calls || (calls == *best_calls && system < *best_system)))
            });
        if is_better {
            best = Some((system, creatable, calls));
        }
    }
    best.map(|(system, _, _)| system).unwrap_or_default()
}

/// `compareByCallsThenKey`.
fn busiest_first(a: (&str, u64), b: (&str, u64)) -> std::cmp::Ordering {
    b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0))
}

/// `resolveDatabaseEndpointRows`: the databases the rows name, the busiest first. Each row
/// is resolved as ingest resolved its spans; rows that reach one endpoint are one database,
/// and the members of one managed cluster are one database, found under the member called
/// by the cluster's own name when a client used it, else the busiest.
pub fn resolve_endpoint_rows(rows: &[EndpointRow]) -> Vec<DiscoveredEndpoint> {
    let mut endpoints: Vec<EndpointCalls> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let attributes: BTreeMap<&str, &str> = [
            ("db.system.name", row.system.as_str()),
            ("server.address", row.address.as_str()),
            ("server.port", row.port.as_str()),
            (INSTANCE_NAME_ATTRIBUTE, row.instance.as_str()),
        ]
        .into_iter()
        .collect();
        let attribute = |key: &str| attributes.get(key).map(|value| (*value).to_string());
        let said = |text: &str| Some(trim(text).to_string()).filter(|text| !text.is_empty());
        let caller = CallerContext {
            kubernetes_namespace: said(&row.caller_namespace),
            kubernetes_cluster_name: said(&row.caller_cluster),
            host_name: None,
            // Only a collector's reading reads these; a client's call never does.
            is_ephemeral: true,
            runs_in_kubernetes: row.caller_in_kubernetes,
        };
        let Some(target) = call_target(&attribute, &caller) else {
            continue;
        };
        let key = target.endpoint.format();
        let index = *index_of.entry(key.clone()).or_insert_with(|| {
            endpoints.push(EndpointCalls {
                key,
                endpoint: target.endpoint.clone(),
                scope: target.scope,
                calls: 0,
                calls_by_system: BTreeMap::new(),
            });
            endpoints.len() - 1
        });
        if let Some(endpoint) = endpoints.get_mut(index) {
            endpoint.calls = endpoint.calls.saturating_add(row.calls);
            let by_system = endpoint.calls_by_system.entry(target.system).or_insert(0);
            *by_system = by_system.saturating_add(row.calls);
        }
    }

    // A managed cluster's own name keys as its members do, so it joins them.
    let mut families: Vec<(String, Option<String>, Vec<EndpointCalls>)> = Vec::new();
    let mut family_of_key: HashMap<String, usize> = HashMap::new();
    for endpoint in endpoints {
        let cluster = cluster_host(&endpoint.endpoint.host);
        let family_key = match &cluster {
            Some(host) => DatabaseEndpoint {
                host: host.clone(),
                ..endpoint.endpoint.clone()
            }
            .format(),
            None => endpoint.key.clone(),
        };
        let index = *family_of_key.entry(family_key.clone()).or_insert_with(|| {
            families.push((family_key, None, Vec::new()));
            families.len() - 1
        });
        if let Some((_, family_cluster, members)) = families.get_mut(index) {
            if cluster.is_some() {
                *family_cluster = cluster;
            }
            members.push(endpoint);
        }
    }

    let mut discovered: Vec<(String, DiscoveredEndpoint)> = Vec::new();
    for (family_key, cluster, mut members) in families {
        members.sort_by(|a, b| busiest_first((&a.key, a.calls), (&b.key, b.calls)));
        let primary_index = cluster
            .as_ref()
            .and_then(|host| {
                members
                    .iter()
                    .position(|member| member.endpoint.host == *host)
            })
            .unwrap_or(0);
        if primary_index >= members.len() {
            continue;
        }
        let primary = members.remove(primary_index);
        let mut calls = primary.calls;
        let mut calls_by_system = primary.calls_by_system.clone();
        for member in &members {
            calls = calls.saturating_add(member.calls);
            for (system, member_calls) in &member.calls_by_system {
                let by_system = calls_by_system.entry(system.clone()).or_insert(0);
                *by_system = by_system.saturating_add(*member_calls);
            }
        }
        let system = pick_system(&calls_by_system);
        members.sort_by(|a, b| a.key.cmp(&b.key));
        let display_name = cluster.map(|host| {
            server_display_name(
                &system,
                Named::Endpoint(&DatabaseEndpoint {
                    host,
                    port: primary.endpoint.port,
                    kubernetes_cluster_name: None,
                }),
            )
        });
        discovered.push((
            family_key,
            DiscoveredEndpoint {
                system,
                endpoint: primary.endpoint,
                scope: primary.scope,
                calls,
                siblings: members.into_iter().map(|member| member.endpoint).collect(),
                display_name,
            },
        ));
    }
    discovered.sort_by(|a, b| busiest_first((&a.0, a.1.calls), (&b.0, b.1.calls)));
    discovered.into_iter().map(|(_, found)| found).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(system: &str, address: &str) -> EndpointRow {
        EndpointRow {
            system: system.to_string(),
            address: address.to_string(),
            calls: 25,
            ..EndpointRow::default()
        }
    }

    fn with_calls(mut row: EndpointRow, calls: u64) -> EndpointRow {
        row.calls = calls;
        row
    }

    fn formatted(found: &[DiscoveredEndpoint]) -> Vec<String> {
        found.iter().map(|found| found.endpoint.format()).collect()
    }

    fn systems_of(rows: &[EndpointRow]) -> Vec<String> {
        resolve_endpoint_rows(rows)
            .into_iter()
            .map(|found| found.system)
            .collect()
    }

    #[test]
    fn the_engine_is_named_as_its_catalog_names_it_and_its_port_is_its_engine_s() {
        let found = resolve_endpoint_rows(&[row("postgres", "Orders.Example.COM.")]);
        assert_eq!(
            found,
            vec![DiscoveredEndpoint {
                system: "postgresql".to_string(),
                endpoint: DatabaseEndpoint {
                    host: "orders.example.com".to_string(),
                    port: Some(5432),
                    kubernetes_cluster_name: None,
                },
                scope: Scope::Global,
                calls: 25,
                siblings: Vec::new(),
                display_name: None,
            }]
        );
    }

    #[test]
    fn a_port_the_spans_say_wins_over_the_engine_s() {
        let mut a = row("postgresql", "a.example.com");
        a.port = "6432".to_string();
        let mut found = formatted(&resolve_endpoint_rows(&[a]));
        found.sort();
        assert_eq!(found, vec!["a.example.com:6432"]);
    }

    #[test]
    fn a_service_s_short_name_is_its_full_name_in_the_caller_s_namespace_and_cluster() {
        let mut short = row("postgresql", "orders-db");
        short.caller_namespace = "shop".to_string();
        short.caller_cluster = "prod-eu".to_string();
        let found = resolve_endpoint_rows(&[short.clone()]);
        assert_eq!(
            formatted(&found),
            vec!["orders-db.shop.svc.cluster.local:5432@prod-eu"]
        );
        assert_eq!(found[0].scope, Scope::Global);

        // Without its cluster, the name means a database only where it is called from.
        short.caller_cluster = String::new();
        let found = resolve_endpoint_rows(&[short]);
        assert_eq!(
            formatted(&found),
            vec!["orders-db.shop.svc.cluster.local:5432"]
        );
        assert_eq!(found[0].scope, Scope::Local);

        let found = resolve_endpoint_rows(&[row("postgresql", "postgres")]);
        assert_eq!(formatted(&found), vec!["postgres:5432"]);
        assert_eq!(found[0].scope, Scope::Local);
    }

    #[test]
    fn a_private_address_is_the_caller_s_cluster_s() {
        let mut in_a_cluster = row("postgresql", "10.0.0.5");
        in_a_cluster.caller_cluster = "prod-eu".to_string();
        let found = resolve_endpoint_rows(&[in_a_cluster, row("postgresql", "10.0.0.6")]);
        let scope_of = |endpoint: &str| {
            found
                .iter()
                .find(|found| found.endpoint.format() == endpoint)
                .map(|found| found.scope)
        };
        assert_eq!(scope_of("10.0.0.5:5432@prod-eu"), Some(Scope::Global));
        assert_eq!(scope_of("10.0.0.6:5432"), Some(Scope::Local));
    }

    #[test]
    fn what_names_no_database_is_left_out() {
        let rows: Vec<EndpointRow> = [
            "localhost",
            "127.0.0.1:5432",
            "::1",
            "host.docker.internal",
            "[REDACTED]",
            "***.***.***.***",
            "/var/run/postgresql",
            "   ",
            "",
        ]
        .iter()
        .map(|address| row("postgresql", address))
        .chain(
            ["", "   "]
                .iter()
                .map(|system| row(system, "orders.example.com")),
        )
        .collect();
        assert_eq!(resolve_endpoint_rows(&rows), Vec::new());
    }

    #[test]
    fn an_engine_nothing_here_knows_is_kept_under_its_own_name() {
        let mut acme = row("AcmeDB", "acme.example.com");
        acme.port = "9000".to_string();
        let found = resolve_endpoint_rows(&[acme]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].system, "acmedb");
        assert_eq!(formatted(&found), vec!["acme.example.com:9000"]);
    }

    #[test]
    fn rows_that_reach_one_endpoint_are_one_database_with_their_calls_summed() {
        let found = resolve_endpoint_rows(&[
            with_calls(row("postgresql", "orders.example.com"), 10),
            with_calls(row("postgres", "ORDERS.example.com:5432"), 5),
            with_calls(
                row(
                    "postgresql",
                    "postgresql://app:pw@orders.example.com/orders",
                ),
                7,
            ),
        ]);
        assert_eq!(formatted(&found), vec!["orders.example.com:5432"]);
        assert_eq!(found[0].calls, 22);
        assert_eq!(found[0].system, "postgresql");

        let mut short = with_calls(row("postgresql", "orders.shop.svc"), 3);
        short.caller_cluster = "prod-eu".to_string();
        let mut full = with_calls(row("postgresql", "orders.shop.svc.cluster.local"), 4);
        full.caller_cluster = "prod-eu".to_string();
        let found = resolve_endpoint_rows(&[short, full]);
        assert_eq!(
            formatted(&found),
            vec!["orders.shop.svc.cluster.local:5432@prod-eu"]
        );
        assert_eq!(found[0].calls, 7);
    }

    #[test]
    fn when_engines_disagree_one_that_may_make_a_row_wins_then_the_busiest() {
        let found = resolve_endpoint_rows(&[
            with_calls(row("other_sql", "crdb.example.com:26257"), 500),
            with_calls(row("postgresql", "crdb.example.com:26257"), 20),
            with_calls(row("cockroachdb", "crdb.example.com:26257"), 30),
        ]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].system, "cockroachdb");
        assert_eq!(found[0].calls, 550);
    }

    #[test]
    fn of_one_family_the_engine_a_client_tells_apart_wins_in_any_order() {
        let found = resolve_endpoint_rows(&[
            with_calls(row("mysql", "orders.example.com"), 900),
            with_calls(row("mariadb", "orders.example.com"), 3),
        ]);
        assert_eq!(found[0].system, "mariadb");
        assert_eq!(found[0].calls, 903);
        assert_eq!(formatted(&found), vec!["orders.example.com:3306"]);

        let rows = [
            row("valkey", "cache.example.com"),
            row("redis", "cache.example.com"),
        ];
        assert_eq!(systems_of(&rows), vec!["valkey"]);
        let reversed = [rows[1].clone(), rows[0].clone()];
        assert_eq!(systems_of(&reversed), vec!["valkey"]);

        assert_eq!(
            systems_of(&[
                with_calls(row("postgres", "crdb.example.com:26257"), 40),
                with_calls(row("postgresql", "crdb.example.com:26257"), 40),
                with_calls(row("cockroachdb", "crdb.example.com:26257"), 1),
            ]),
            vec!["cockroachdb"]
        );
    }

    #[test]
    fn of_two_forks_the_busier_wins_then_the_name() {
        // An address without a port is on each engine's own: MySQL's forks share 3306, and
        // TiDB's 4000 is a database of its own, as Node's grouping by endpoint made it.
        let rows = [
            with_calls(row("mysql", "x.example.com"), 500),
            with_calls(row("tidb", "x.example.com"), 7),
            with_calls(row("mariadb", "x.example.com"), 9),
        ];
        assert_eq!(systems_of(&rows), vec!["mariadb", "tidb"]);
        assert_eq!(
            formatted(&resolve_endpoint_rows(&rows)),
            vec!["x.example.com:3306", "x.example.com:4000"]
        );
        let reversed: Vec<EndpointRow> = rows.iter().rev().cloned().collect();
        assert_eq!(systems_of(&reversed), vec!["mariadb", "tidb"]);

        let tied = [
            with_calls(row("tidb", "x.example.com"), 9),
            with_calls(row("mariadb", "x.example.com"), 9),
        ];
        assert_eq!(systems_of(&tied), vec!["mariadb", "tidb"]);
        let reversed = [tied[1].clone(), tied[0].clone()];
        assert_eq!(systems_of(&reversed), vec!["mariadb", "tidb"]);
    }

    #[test]
    fn a_family_s_calls_count_together_and_an_unknown_engine_joins_none() {
        let found = resolve_endpoint_rows(&[
            with_calls(row("mysql", "x.example.com:1"), 45),
            with_calls(row("postgresql", "x.example.com:1"), 25),
            with_calls(row("cockroachdb", "x.example.com:1"), 25),
        ]);
        assert_eq!(found[0].system, "cockroachdb");
        assert_eq!(found[0].calls, 95);

        assert_eq!(
            systems_of(&[
                with_calls(row("mysql_fork_x", "x.example.com:3306"), 1000),
                with_calls(row("mysql", "x.example.com:3306"), 1),
            ]),
            vec!["mysql"]
        );

        // A tie is broken by the name, whatever the order.
        assert_eq!(
            systems_of(&[
                row("postgresql", "x.example.com:1"),
                row("mysql", "x.example.com:1"),
            ]),
            vec!["mysql"]
        );
        assert_eq!(
            systems_of(&[
                row("mysql", "x.example.com:1"),
                row("postgresql", "x.example.com:1"),
            ]),
            vec!["mysql"]
        );
    }

    #[test]
    fn the_busiest_databases_come_first_then_by_endpoint() {
        let found = resolve_endpoint_rows(&[
            with_calls(row("postgresql", "b.example.com"), 5),
            with_calls(row("postgresql", "c.example.com"), 90),
            with_calls(row("postgresql", "a.example.com"), 5),
        ]);
        assert_eq!(
            formatted(&found),
            vec![
                "c.example.com:5432",
                "a.example.com:5432",
                "b.example.com:5432"
            ]
        );
    }

    #[test]
    fn a_managed_cluster_s_members_are_one_database_named_after_the_cluster() {
        let found = resolve_endpoint_rows(&[
            with_calls(row("mongodb", "orders-shard-00-01.abcde.mongodb.net"), 40),
            with_calls(row("mongodb", "orders-shard-00-00.abcde.mongodb.net"), 30),
            with_calls(row("mongodb", "orders.abcde.mongodb.net"), 1),
        ]);
        assert_eq!(found.len(), 1);
        let cluster = &found[0];
        assert_eq!(cluster.endpoint.format(), "orders.abcde.mongodb.net:27017");
        assert_eq!(cluster.calls, 71);
        assert_eq!(
            cluster
                .siblings
                .iter()
                .map(DatabaseEndpoint::format)
                .collect::<Vec<_>>(),
            vec![
                "orders-shard-00-00.abcde.mongodb.net:27017",
                "orders-shard-00-01.abcde.mongodb.net:27017",
            ]
        );
        assert_eq!(
            cluster.display_name.as_deref(),
            Some("MongoDB orders.abcde.mongodb.net:27017")
        );
        assert_eq!(cluster.endpoints().len(), 3);

        // Without the cluster's own name, the busiest member is the one it is found under.
        let found = resolve_endpoint_rows(&[
            with_calls(row("mongodb", "orders-shard-00-00.abcde.mongodb.net"), 30),
            with_calls(row("mongodb", "orders-shard-00-01.abcde.mongodb.net"), 40),
        ]);
        assert_eq!(
            found[0].endpoint.format(),
            "orders-shard-00-01.abcde.mongodb.net:27017"
        );
        assert_eq!(found[0].siblings.len(), 1);
    }

    #[test]
    fn a_row_is_read_from_the_query_s_json_as_clickhouse_writes_it() {
        let row = EndpointRow::of_json(&json!({
            "dbSystem": "postgresql",
            "serverAddress": "orders.example.com",
            "serverPort": 7432,
            "dbInstance": "",
            "callerNamespace": "shop",
            "callerInKubernetes": "1",
            "callerCluster": "",
            "callCount": "12",
        }));
        assert_eq!(row.port, "7432");
        assert!(row.caller_in_kubernetes);
        assert_eq!(row.calls, 12);
        for (count, calls) in [
            (json!("not-a-number"), 0),
            (json!(-4), 0),
            (json!(null), 0),
            (json!(2.6), 3),
        ] {
            assert_eq!(count_of(&count), calls, "{count}");
        }
        assert!(!is_flag_set(&json!(0)));
        assert!(is_flag_set(&json!(true)));
    }

    fn candidate() -> DiscoveredEndpoint {
        DiscoveredEndpoint {
            system: "postgresql".to_string(),
            endpoint: DatabaseEndpoint {
                host: "orders.example.com".to_string(),
                port: Some(5432),
                kubernetes_cluster_name: None,
            },
            scope: Scope::Global,
            calls: 50,
            siblings: Vec::new(),
            display_name: None,
        }
    }

    #[test]
    fn only_a_busy_database_named_by_host_of_a_server_engine_may_be_made() {
        assert!(candidate().may_create(10));
        assert!(candidate().may_create(50));
        assert!(!candidate().may_create(51));

        let mut local = candidate();
        local.scope = Scope::Local;
        assert!(!local.may_create(10));

        for (host, cluster) in [
            ("34.120.1.9", None),
            ("10.0.0.5", Some("prod-eu")),
            ("2001:db8::1", None),
        ] {
            let mut by_address = candidate();
            by_address.endpoint.host = host.to_string();
            by_address.endpoint.kubernetes_cluster_name = cluster.map(str::to_string);
            assert!(!by_address.may_create(10), "{host}");
        }

        let mut client_socket = candidate();
        client_socket.endpoint.port = Some(40123);
        assert!(!client_socket.may_create(10));

        for system in ["acmedb", "aws.dynamodb", "gcp.spanner", "sqlite"] {
            let mut engine = candidate();
            engine.system = system.to_string();
            engine.endpoint.host = "dynamodb.us-east-1.amazonaws.com".to_string();
            engine.endpoint.port = Some(443);
            assert!(!engine.may_create(10), "{system}");
        }

        let mut in_a_cluster = candidate();
        in_a_cluster.endpoint = DatabaseEndpoint {
            host: "orders-db.shop.svc.cluster.local".to_string(),
            port: Some(5432),
            kubernetes_cluster_name: Some("prod-eu".to_string()),
        };
        assert!(in_a_cluster.may_create(10));
    }
}
