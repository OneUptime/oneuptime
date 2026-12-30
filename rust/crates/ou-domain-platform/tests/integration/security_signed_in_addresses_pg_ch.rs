//! Which addresses the project's signed-in users came from (`SecuritySignedInAddresses`), on a
//! test PostgreSQL and ClickHouse: a request counts for its address under every name and in every
//! spelling an event's address is read from, and OneUptime says so when it cannot tell (#18760).
//! The step "Block the address" of a case finds the requests of an address by the same names.

use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::hashed_address::scrub_hash_token_of_ip;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_domain_platform::security_automatic_response::repeat_offenders::read_record;
use ou_domain_platform::security_automatic_response::signed_in::{
    no_addresses_message, only_named_message, SignedInCheck, SignedInManyCheck, SignedInReader,
    SignedInSource, SignedInUser,
};
use ou_domain_platform::security_case_step_checks::evidence::address_requests::{
    read_address_coverage, read_address_requests,
};
use ou_domain_platform::security_case_step_checks::types::AddressCoverage;
use ou_security::log_parsers::client_address_trust::{
    span_address_attributes, to_trusted_proxies, AddressAttributes, TrustedProxies,
};
use ou_security::log_parsers::web_attack::log_address_attributes;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "signed-in-addresses-test-secret";
const TABLES: [&str; 3] = ["SecurityEventItemV1", "SpanItemV3", "LogItemV3"];

/// A project whose app records its requests.
struct App {
    pool: PgPool,
    ch: ClickHouseClient,
    project: Uuid,
    now: DateTime<Utc>,
    proxies: TrustedProxies,
}

impl App {
    fn new(pool: &PgPool, ch: &ClickHouseClient) -> Self {
        Self {
            pool: pool.clone(),
            ch: ch.clone(),
            project: Uuid::new_v4(),
            now: Utc::now(),
            proxies: TrustedProxies::default(),
        }
    }

    fn reader(&self) -> SignedInReader<'_> {
        SignedInReader {
            pool: &self.pool,
            clickhouse: &self.ch,
            encryption_secret: SECRET,
            proxies: &self.proxies,
        }
    }

    fn since(&self) -> DateTime<Utc> {
        self.now - Duration::days(30)
    }

    /// Requests of `users`, a day ago, each with what it records of where it came from.
    async fn requests(&self, table: &str, requests: &[(&str, Value)]) -> TestResult {
        let at = self.now - Duration::days(1);
        let mut rows = String::new();
        for (user, recorded) in requests {
            let mut attributes = recorded.clone();
            attributes["enduser.id"] = json!(user);
            let mut row = json!({
                "_id": Uuid::now_v7(),
                "projectId": self.project,
                "primaryEntityId": self.project,
                "attributes": attributes,
                "createdAt": format_clickhouse_datetime(at),
                "retentionDate": format_clickhouse_datetime(at + Duration::days(60)),
            });
            if table == "SpanItemV3" {
                row["startTime"] = json!(format_clickhouse_datetime64(at));
                row["endTime"] = json!(format_clickhouse_datetime64(at));
                row["traceId"] = json!(Uuid::new_v4().simple().to_string());
                row["kind"] = json!("SPAN_KIND_SERVER");
            } else {
                row["time"] = json!(format_clickhouse_datetime64(at));
            }
            rows.push_str(&row.to_string());
            rows.push('\n');
        }
        self.ch
            .insert_json_each_row_bytes(table, rows.as_bytes())
            .await?;
        Ok(())
    }

    /// Log lines that hold nothing but their text, a day ago.
    async fn log_lines(&self, lines: &[&str]) -> TestResult {
        let at = self.now - Duration::days(1);
        for line in lines {
            let row = json!({
                "_id": Uuid::now_v7(),
                "projectId": self.project,
                "primaryEntityId": self.project,
                "time": format_clickhouse_datetime64(at),
                "body": line,
                "attributes": {},
                "createdAt": format_clickhouse_datetime(at),
                "retentionDate": format_clickhouse_datetime(at + Duration::days(60)),
            });
            self.ch
                .insert_json_each_row_bytes("LogItemV3", row.to_string().as_bytes())
                .await?;
        }
        Ok(())
    }

    /// How many requests of the address the step "Block the address" counts around a day ago.
    async fn counted(&self, address: &str) -> TestResult<i64> {
        let start = self.now - Duration::days(1) - Duration::minutes(10);
        let end = start + Duration::minutes(20);
        let (now, project) = (self.now, self.project);
        let read =
            read_address_requests(&self.ch, None, project, address, start, end, None, end, now);
        let reading = read.await.map_err(|error| format!("{error:?}"))?;
        Ok(reading.total)
    }

    async fn check(&self, value: &str) -> SignedInCheck {
        self.reader()
            .check(self.project, value, self.now, self.since())
            .await
    }

    async fn check_many(&self, addresses: &[String]) -> SignedInManyCheck {
        let asked: Vec<(String, DateTime<Utc>)> = addresses
            .iter()
            .map(|address| (address.clone(), self.since()))
            .collect();
        self.reader()
            .check_many(self.project, &asked, self.now)
            .await
    }
}

/// Who used the address, by name.
fn names(check: &SignedInCheck) -> Vec<&str> {
    match check {
        SignedInCheck::SignedIn(users) => users.iter().map(|user| user.name.as_str()).collect(),
        _ => Vec::new(),
    }
}

/// A request for each name of `recorded`, which alone says where it came from: its user, its
/// address, and what it records. A header names the balancers behind the visitor too.
fn one_request_a_name(recorded: &AddressAttributes, network: &str) -> Vec<(String, String, Value)> {
    let of = |names: &[&'static str], write: &dyn Fn(&str) -> String, first: usize| {
        let mut requests = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let address = format!("{network}.{}", first + index);
            requests.push((
                format!("{name}@example.com"),
                address.clone(),
                json!({ *name: write(&address) }),
            ));
        }
        requests
    };
    [
        of(&recorded.single(), &str::to_string, 1),
        of(
            &recorded.forwarded_for,
            &|address| format!("{address}, 10.0.0.9, 10.0.0.10"),
            100,
        ),
        of(
            &recorded.forwarded,
            &|address| format!("for=\"{address}:4711\";proto=https, for=10.0.0.9"),
            200,
        ),
    ]
    .concat()
}

/// A request of a signed-in user counts for its address under each name an event's address is read
/// from: a span's, and a log line's.
#[tokio::test]
async fn a_request_counts_for_its_address_under_each_name_an_events_is_read_from() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    for (table, recorded, network) in [
        ("SpanItemV3", span_address_attributes(), "198.51.100"),
        ("LogItemV3", log_address_attributes(), "203.0.113"),
    ] {
        let app = App::new(&pool, &ch);
        let requests = one_request_a_name(&recorded, network);
        assert_eq!(requests.len(), recorded.all().len());
        let rows: Vec<(&str, Value)> = requests
            .iter()
            .map(|(user, _, recorded)| (user.as_str(), recorded.clone()))
            .collect();
        app.requests(table, &rows).await?;

        let addresses: Vec<String> = requests
            .iter()
            .map(|(_, address, _)| address.clone())
            .collect();
        let found = app.check_many(&addresses).await;
        let who = |users: &[SignedInUser]| -> Vec<String> {
            users.iter().map(|user| user.name.clone()).collect()
        };
        let found_by_address: BTreeMap<&str, Vec<String>> = found
            .users
            .iter()
            .map(|(address, users)| (address.as_str(), who(users)))
            .collect();
        let expected: BTreeMap<&str, Vec<String>> = requests
            .iter()
            .map(|(user, address, _)| (address.as_str(), vec![user.clone()]))
            .collect();
        assert_eq!(found_by_address, expected, "{table}");
        assert!(found.unsure.is_empty(), "{table}: {:?}", found.unsure);
        // One of each kind, asked about alone as a policy and a person's block ask.
        for (user, address, _) in [&requests[0], &requests[requests.len() - 1]] {
            let check = app.check(address).await;
            assert_eq!(names(&check), [user.as_str()], "{table}: {check:?}");
        }
    }
    Ok(())
}

/// However a source writes an address, it is the same one: with a port, in a list, in capitals,
/// with its zeros, as IPv6 maps an IPv4 one, or as the token a Hash rule leaves of it.
#[tokio::test]
async fn an_address_counts_in_every_spelling_and_as_a_hash_rule_leaves_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let app = App::new(&pool, &ch);
    let forwarded_for = "http.request.header.x-forwarded-for";
    app.requests(
        "SpanItemV3",
        &[
            ("mapped", json!({ "network.peer.address": "::ffff:198.51.100.7" })),
            ("capitals", json!({ "client.address": "2001:DB8::7" })),
            ("in-full", json!({ "network.peer.address": "2001:db8:0:0:0:0:0:a" })),
            ("listed", json!({ forwarded_for: "[\"198.51.100.8\"]" })),
            ("ported", json!({ forwarded_for: "198.51.100.9:51234, 10.0.0.9" })),
            (
                "quoted",
                json!({ "http.request.header.forwarded": "by=10.0.0.9;for=\"[2001:db8::9]:4711\"" }),
            ),
        ],
    )
    .await?;
    app.requests(
        "LogItemV3",
        &[("with-port", json!({ "remote_addr": "198.51.100.10:51234" }))],
    )
    .await?;
    for (address, user) in [
        ("198.51.100.7", "mapped"),
        ("2001:db8::7", "capitals"),
        ("2001:db8::a", "in-full"),
        ("198.51.100.8", "listed"),
        ("198.51.100.9", "ported"),
        ("2001:db8::9", "quoted"),
        ("198.51.100.10", "with-port"),
        // A range holds what an address in it was used for, also one too wide to list.
        ("198.51.100.8/30", "listed"),
        ("198.51.100.10/31", "with-port"),
        ("2001:db8::/64", "in-full"),
    ] {
        let check = app.check(address).await;
        assert!(names(&check).contains(&user), "{address}: {check:?}");
    }
    assert_eq!(app.check("198.51.100.11").await, SignedInCheck::None);

    let hashed = App::new(&pool, &ch);
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ($1, 'Hashed addresses', 'hashed-addresses', 1, 'System', NOW(), NOW())"#,
    )
    .bind(hashed.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TraceScrubRule" ("_id", "version", "projectId", "name", "patternType",
               "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Hash addresses', 'ipAddress', 'hash', 'both', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(hashed.project)
    .execute(&pool)
    .await?;
    let project = hashed.project.to_string();
    let token = |address: &str| scrub_hash_token_of_ip(SECRET, &project, address);
    let of_header = format!("{}, 10.0.0.9", token("198.51.100.13"));
    hashed
        .requests(
            "SpanItemV3",
            &[
                (
                    "alone",
                    json!({ "network.peer.address": token("198.51.100.12") }),
                ),
                ("in-a-header", json!({ forwarded_for: of_header })),
            ],
        )
        .await?;
    for (address, user) in [("198.51.100.12", "alone"), ("198.51.100.13", "in-a-header")] {
        let check = hashed.check(address).await;
        assert_eq!(names(&check), [user], "{address}: {check:?}");
    }
    Ok(())
}

/// Whose request it was is read as an event's address is: behind a trusted proxy from the right of
/// X-Forwarded-For, and otherwise from the connection. Of an address a request only names, OneUptime
/// says that it cannot tell, and who sent it.
#[tokio::test]
async fn an_address_a_request_only_names_is_left_to_a_person() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let mut app = App::new(&pool, &ch);
    let behind = |visitor: &str, proxy: &str| {
        json!({
            "network.peer.address": proxy,
            "http.request.header.x-forwarded-for": visitor,
        })
    };
    app.requests(
        "SpanItemV3",
        &[
            ("jane", behind("192.0.2.60, 198.51.100.60", "203.0.113.5")),
            ("omar", behind("192.0.2.61, 198.51.100.61", "10.0.0.9")),
        ],
    )
    .await?;
    let user = |name: &str| SignedInUser {
        name: name.to_string(),
        source: SignedInSource::Requests,
        last_seen_at: None,
    };

    // Omar came through a balancer: the address before it is his, whatever stands further left.
    assert_eq!(names(&app.check("198.51.100.61").await), ["omar"]);
    assert_eq!(
        app.check("192.0.2.61").await,
        SignedInCheck::CannotTell(only_named_message("192.0.2.61", &[user("omar")]))
    );
    // Jane's own connection is the one with the address nobody vouches for.
    assert_eq!(names(&app.check("203.0.113.5").await), ["jane"]);
    assert_eq!(
        app.check("198.51.100.60").await,
        SignedInCheck::CannotTell(only_named_message("198.51.100.60", &[user("jane")]))
    );
    let both = app
        .check_many(&["198.51.100.60".to_string(), "203.0.113.5".to_string()])
        .await;
    assert_eq!(both.users.keys().collect::<Vec<_>>(), ["203.0.113.5"]);
    assert_eq!(both.unsure.keys().collect::<Vec<_>>(), ["198.51.100.60"]);
    assert_eq!(both.unknown_reason, None);

    // Listed as a Trusted Proxy, it passes on whom it names.
    app.proxies = to_trusted_proxies("203.0.113.5");
    assert_eq!(names(&app.check("198.51.100.60").await), ["jane"]);
    assert_eq!(
        app.check("192.0.2.60").await,
        SignedInCheck::CannotTell(only_named_message("192.0.2.60", &[user("jane")]))
    );
    Ok(())
}

/// Requests of signed-in users that hold no address say nothing about any, and OneUptime says so.
/// An app without signed-in requests has none of them to tell of.
#[tokio::test]
async fn requests_without_an_address_leave_every_address_to_a_person() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let silent = App::new(&pool, &ch);
    assert_eq!(silent.check("198.51.100.70").await, SignedInCheck::None);

    let app = App::new(&pool, &ch);
    app.requests("SpanItemV3", &[("jane", json!({ "url.path": "/" }))])
        .await?;
    assert_eq!(
        app.check("198.51.100.70").await,
        SignedInCheck::CannotTell(no_addresses_message("198.51.100.70"))
    );
    let many = app.check_many(&["198.51.100.70".to_string()]).await;
    assert_eq!(
        many.unknown_reason,
        Some(no_addresses_message("198.51.100.70"))
    );
    assert!(many.users.is_empty() && many.unsure.is_empty());

    // One request that holds an address tells how the app records it.
    app.requests(
        "SpanItemV3",
        &[("jane", json!({ "client.address": "198.51.100.71" }))],
    )
    .await?;
    assert_eq!(app.check("198.51.100.70").await, SignedInCheck::None);
    Ok(())
}

/// The step "Block the address" counts a request of the address under each of the same names, and
/// in an access log line's client field and header.
#[tokio::test]
async fn the_step_of_a_block_counts_requests_by_the_same_names() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    for (table, recorded, network) in [
        ("SpanItemV3", span_address_attributes(), "198.51.100"),
        ("LogItemV3", log_address_attributes(), "203.0.113"),
    ] {
        let app = App::new(&pool, &ch);
        let requests = one_request_a_name(&recorded, network);
        let rows: Vec<(&str, Value)> = requests
            .iter()
            .map(|(user, _, recorded)| (user.as_str(), recorded.clone()))
            .collect();
        app.requests(table, &rows).await?;
        for (user, address, _) in &requests {
            assert_eq!(app.counted(address).await?, 1, "{table}: {user}");
        }
        assert_eq!(app.counted(&format!("{network}.250")).await?, 0);
    }

    let app = App::new(&pool, &ch);
    app.log_lines(&[
        "198.51.100.7 - - [20/Dec/2026:10:00:00 +0000] \"GET / HTTP/1.1\" 200 612",
        r#"{"remote_addr":"10.0.0.9","http_x_forwarded_for":"198.51.100.8, 10.0.0.10","uri":"/"}"#,
        r#"{"client_ip": "198.51.100.9", "uri": "/"}"#,
        r#"{"client_ip": "203.0.113.9", "uri": "/?from=198.51.100.10"}"#,
    ])
    .await?;
    for (address, count) in [
        ("198.51.100.7", 1),
        ("198.51.100.8", 1),
        ("198.51.100.9", 1),
        ("198.51.100.10", 0),
        ("98.51.100.7", 0),
    ] {
        assert_eq!(app.counted(address).await?, count, "{address}");
    }
    Ok(())
}

/// Whether the app's requests say where they came from is told by the same names too: whom a
/// balancer forwards stands before the balancer's own address.
#[tokio::test]
async fn the_step_of_a_block_knows_whether_requests_say_where_they_came_from() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let balancer = json!({ "network.peer.address": "10.0.0.9" });
    let mut forwarded = balancer.clone();
    forwarded["http.request.header.x-forwarded-for"] = json!("198.51.100.7, 10.0.0.10");
    for (recorded, coverage, address) in [
        (
            json!({ "network.peer.address": "198.51.100.7" }),
            AddressCoverage::Sees,
            Some("198.51.100.7"),
        ),
        (forwarded, AddressCoverage::Sees, Some("198.51.100.7")),
        (
            balancer,
            AddressCoverage::LoadBalancerAddresses,
            Some("10.0.0.9"),
        ),
        (
            json!({ "url.path": "/" }),
            AddressCoverage::NoClientAddress,
            None,
        ),
    ] {
        let mut app = App::new(&pool, &ch);
        app.requests("SpanItemV3", &[("jane", recorded.clone())])
            .await?;
        // As if that day had passed.
        app.now = app.now - Duration::days(1) + Duration::minutes(10);
        let read = read_address_coverage(&app.ch, app.project, app.now);
        let reading = read.await.map_err(|error| format!("{error:?}"))?;
        assert_eq!(reading.coverage, Some(coverage), "{recorded}");
        let seen: Vec<&str> = reading.top_addresses.iter().map(String::as_str).collect();
        assert_eq!(seen, address.into_iter().collect::<Vec<_>>(), "{recorded}");
    }
    Ok(())
}

/// Named-key scrub rules on client-address attributes block silent automatic blocking: a redacting
/// rule yields `CannotTell` naming the rule, and a hashing rule checks ClickHouse for authentication
/// successes whose address was stripped (`has_hidden_sign_ins`). Also exercises network-overlap and
/// ASN lookups in `repeat_offenders::read_record`.
#[tokio::test]
async fn named_keys_scrub_rules_hidden_sign_ins_and_repeat_offender_network_and_asn_reads(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let app = App::new(&pool, &ch);
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Scrub Project', $2)"#,
    )
    .bind(app.project)
    .bind(format!("scrub-{}", app.project.simple()))
    .execute(&pool)
    .await?;

    // 1. NamedKeys scrub rule redacting `client.address` -> CannotTell naming the rule.
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" (
               "_id", "version", "projectId", "name", "patternType", "scrubAction",
               "fieldsToScrub", "attributeKeys", "isEnabled", "sortOrder"
           ) VALUES (
               $1, 1, $2, 'Hide Client Addr', 'namedKeys', 'redact',
               'attributes', '["client.address"]'::jsonb, TRUE, 1
           )"#,
    )
    .bind(rule_id)
    .bind(app.project)
    .execute(&pool)
    .await?;

    let redacted = app.check("198.51.100.44").await;
    match &redacted {
        SignedInCheck::CannotTell(reason) => {
            assert!(reason.contains("Hide Client Addr"), "reason={reason}");
        }
        other => {
            return Err(format!("expected CannotTell for namedKeys redact, got {other:?}").into())
        }
    }

    // 2. Switch rule to `hash` and insert an authentication success with `principalIp = ''`
    //    -> `has_hidden_sign_ins` flags hidden sign-ins instead of returning `None`.
    sqlx::query(r#"UPDATE "LogScrubRule" SET "scrubAction" = 'hash' WHERE "_id" = $1"#)
        .bind(rule_id)
        .execute(&pool)
        .await?;
    let at = app.now - Duration::hours(2);
    let auth_event = json!({
        "_id": Uuid::now_v7(),
        "projectId": app.project,
        "primaryEntityId": app.project,
        "time": format_clickhouse_datetime64(at),
        "classUid": 3002,
        "statusName": "Success",
        "principalUser": "alice@example.com",
        "principalIp": "",
        "createdAt": format_clickhouse_datetime(at),
        "retentionDate": format_clickhouse_datetime(at + Duration::days(60)),
    });
    ch.insert_json_each_row_bytes("SecurityEventItemV1", auth_event.to_string().as_bytes())
        .await?;

    let hidden = app.check("198.51.100.44").await;
    match &hidden {
        SignedInCheck::CannotTell(reason) => {
            assert!(
                reason.contains("sign-in") || reason.contains("198.51.100.44"),
                "reason={reason}"
            );
        }
        other => {
            return Err(format!("expected CannotTell for hidden sign-ins, got {other:?}").into())
        }
    }

    // 3. `repeat_offenders::read_record`: network CIDR lookup matches single-IP blocks inside it,
    //    and single-IP lookup counts ASN blocks when `asns` are supplied.
    for (indicator_type, value) in [("IpAddress", "198.51.100.45"), ("Asn", "AS64512")] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" (
                   "_id", "version", "projectId", "indicatorType", "value", "action", "state",
                   "reach", "source", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4, 'Block', 'Active', 'Edge', 'Person', NOW(), NOW()
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(app.project)
        .bind(indicator_type)
        .bind(value)
        .execute(&pool)
        .await?;
    }

    let net_record = read_record(&pool, app.project, "198.51.100.0/24", app.now, &[])
        .await
        .map_err(|e| format!("net read_record: {e}"))?;
    assert!(
        net_record.blocks.iter().any(|b| b.value == "198.51.100.45"),
        "expected IP inside /24: {:?}",
        net_record.blocks
    );

    let asn_record = read_record(
        &pool,
        app.project,
        "198.51.100.77",
        app.now,
        &["AS64512".to_string(), "AS64512".to_string()],
    )
    .await
    .map_err(|e| format!("asn read_record: {e}"))?;
    assert!(
        asn_record.blocks.iter().any(|b| b.value == "AS64512"),
        "expected ASN block in single-IP record: {:?}",
        asn_record.blocks
    );
    assert!(
        read_record(&pool, app.project, "not-an-address", app.now, &[])
            .await
            .is_err()
    );
    Ok(())
}
