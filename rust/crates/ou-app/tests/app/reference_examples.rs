//! What the API reference shows of each resource, asked of the server as `ou_app::compose`
//! builds it (#16979): the fields are the API description's, the requests of the examples are
//! taken, what is answered has the form the page shows, and a refusal has its words.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use futures::stream::{self, StreamExt};
use ou_app::{AppServer, Datastores};
use ou_cache::CacheBackend;
use ou_codegen::{generate_openapi_spec, OpenApiBuildOptions};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::{any_record, store_record};
use ou_frontend_host::api_reference::{
    is_master_admin_api_table, ReferenceCatalog, ReferenceExample, ReferenceField,
    ReferenceResource,
};
use ou_schema_ir::{find_ch_table, find_pg_table, is_api_excluded_permissions};
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

use crate::reference_answers::key_with;
use crate::support::{
    compose, image, master_admin_cookie, mounted, on_a_stack_of_its_own, post_json, send,
    signed_in_owner, Answer, Services, TestResult, LIMIT,
};

const ENCRYPTION_SECRET: &str = concat!("reference-examples-", "encryption-0123456789");

/// How many requests are under way at once.
const AT_ONCE: usize = 8;

/// The records that only the person who has them reads: no key does.
const PERSONAL: [&str; 4] = [
    "AIConversation",
    "AIConversationMessage",
    "AIRun",
    "AIRunEvent",
];

/// What the examples count on that nobody sends through the API, by the page of the record that
/// has it: a domain shown to be the project's own, what a probe reports of itself, and a web ACL
/// that a connected cloud account lists.
const FROM_ELSEWHERE: [(&str, &str); 4] = [
    ("domain", r#"UPDATE "Domain" SET "isVerified" = TRUE"#),
    (
        "probe",
        r#"UPDATE "Probe" SET "packetCaptureCapability" =
             '{"isEnabled": true, "isToolAvailable": true, "interfaces": [{"name": "eth0"}]}'"#,
    ),
    (
        "cloud-connection",
        r#"UPDATE "CloudConnection" SET "config" = "config" || '{"wafBlocklist": "rule"}'"#,
    ),
    (
        "cloud-resource",
        r#"UPDATE "CloudResource"
           SET "cloudProvider" = 'aws', "cloudResourceType" = 'AWS::WAFv2::WebACL',
               "cloudAccountId" = '123456789012', "cloudRegion" = 'us-east-1',
               "cloudProperties" = '{"Name": "shop", "Scope": "REGIONAL",
                 "Id": "a1b2c3d4-5e6f-4a7b-8c9d-0e1f2a3b4c5d"}',
               "cloudConnectionId" = (SELECT "_id" FROM "CloudConnection" LIMIT 1)"#,
    ),
];

/// The pages whose create asks a code host for the pull request it names: no test has one.
const ASKS_A_CODE_HOST: [&str; 2] = [
    "data-security-issue-pull-request",
    "security-case-pull-request",
];

/// What happens beside the API before an example is sent, by its operation and its page. What a
/// project has one of from the start is gone, which the examples make again; OneUptime has taken
/// its rules out of a web ACL and forgets it; a status event of a network site is an old one, with
/// a later one after it.
const BEFORE: [(&str, &str, &str); 5] = [
    (
        "create",
        "data-security-setting",
        r#"DELETE FROM "DataSecuritySetting""#,
    ),
    (
        "create",
        "security-log-source",
        r#"DELETE FROM "SecurityLogSource""#,
    ),
    (
        "create",
        "security-telemetry-source",
        r#"DELETE FROM "SecurityTelemetrySource""#,
    ),
    (
        "update",
        "cloud-connection",
        r#"DELETE FROM "SecurityBlockCloudWaf""#,
    ),
    (
        "delete",
        "network-site-status-timeline",
        r#"WITH "later" AS (
             INSERT INTO "NetworkSiteStatusTimeline"
             SELECT (jsonb_populate_record(event, jsonb_build_object('_id', gen_random_uuid()))).*
             FROM "NetworkSiteStatusTimeline" AS event
           )
           UPDATE "NetworkSiteStatusTimeline"
           SET "startsAt" = NOW() - INTERVAL '200 days', "endsAt" = NOW() - INTERVAL '100 days'"#,
    ),
];

/// The telemetry that is read and deleted with the reference's own.
const BESIDE_THE_TELEMETRY: [&str; 2] = ["MutableMetricItem", "RumSessionV1"];

/// The records of a self-hosted server, which has them all.
fn catalog() -> ReferenceCatalog {
    ReferenceCatalog::from_schema_ir(false)
}

/// The name of a field's permissions: who may create, update or read it.
type Permissions = fn(&ReferenceField) -> &Vec<&'static str>;

/// A page names the fields the API description names, and asks for the same ones on a create.
#[test]
fn a_page_lists_the_fields_of_the_api_description() -> TestResult {
    let description = generate_openapi_spec(&OpenApiBuildOptions::default())?.document;
    let schemas = &description["components"]["schemas"];
    let mut compared = 0;
    let mut wrong = Vec::new();
    for resource in &catalog().resources {
        let fields = resource.fields();
        let mut compare = |schema: &str, shown: BTreeSet<&str>, described: BTreeSet<&str>| {
            compared += 1;
            let only_shown: Vec<_> = shown.difference(&described).collect();
            let only_described: Vec<_> = described.difference(&shown).collect();
            if shown != described {
                let table = &resource.table_name;
                wrong.push(format!(
                    "{table}{schema}: {only_shown:?} on the page alone, {only_described:?} not on it"
                ));
            }
        };
        let schemas: [(&str, Permissions); 3] = [
            ("CreateSchema", |field| &field.create),
            ("UpdateSchema", |field| &field.update),
            ("SelectSchema", |field| &field.read),
        ];
        for (name, who_may) in schemas {
            let schema = &schemas_of(&description, &resource.table_name, name);
            let Some(described) = schema["properties"].as_object() else {
                continue;
            };
            // The description names one other record by its ID alone, and what the database
            // keeps for itself in a table of records too.
            let shown = fields
                .iter()
                .filter(|field| !who_may(field).is_empty() && field.kind != "Entity")
                .map(|field| field.name);
            let described = described.keys().map(String::as_str);
            let is_a_record = find_pg_table(&resource.table_name).is_some();
            let described =
                described.filter(|name| !(is_a_record && matches!(*name, "deletedAt" | "version")));
            compare(name, shown.collect(), described.collect());
            if name == "CreateSchema" {
                let required = fields.iter().filter(|field| field.is_required);
                let described = schema["required"].as_array().into_iter().flatten();
                compare(
                    "CreateSchema's required",
                    required.map(|field| field.name).collect(),
                    described.filter_map(Value::as_str).collect(),
                );
            }
        }
    }
    assert!(
        schemas.is_object() && compared > 1500,
        "{compared} compared"
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The schema `name` of the table `table`.
fn schemas_of<'a>(description: &'a Value, table: &str, name: &str) -> &'a Value {
    &description["components"]["schemas"][format!("{table}{name}")]
}

/// Whether the records of `resource` are written with an Enterprise license alone, which the
/// tests' server has none of.
fn needs_enterprise(resource: &ReferenceResource) -> bool {
    find_pg_table(&resource.table_name).is_some_and(|table| table.requires_enterprise)
}

/// Everybody signed in has just confirmed that it's them, as a change of how they sign in asks.
async fn confirm_sessions(pool: &PgPool, env: &EnvSource) -> TestResult {
    let datastores = Datastores::connect(env, LIMIT).await?;
    let valkey = datastores.cache.ok_or("the tests have a Valkey")?;
    let sessions: Vec<(Uuid, Uuid)> =
        sqlx::query_as(r#"SELECT "_id", "userId" FROM "UserSession""#)
            .fetch_all(pool)
            .await?;
    for (session, user) in sessions {
        let key = format!("reauthentication:confirmed:{session}");
        let kept = json!({ "userId": user, "confirmedAt": Utc::now().timestamp_millis() });
        let for_the_test = Duration::from_secs(600);
        valkey.set(&key, kept.to_string(), for_the_test).await?;
    }
    Ok(())
}

/// A server with a project, and those who ask it.
struct Asked {
    server: AppServer,
    pool: PgPool,
    project: String,
    owner: Uuid,
    /// The cookies of the project's owner and of a master admin.
    cookie: String,
    admin: String,
    /// A key that may do all in the project, and one that may read its labels.
    key: String,
    weak_key: String,
    _services: Services,
    _clickhouse: TestClickHouseDatabase,
    _files: TempDir,
}

impl Asked {
    async fn start() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let catalog = catalog();
        let tables = catalog.resources.iter().map(|one| one.table_name.as_str());
        let telemetry: Vec<&str> = tables
            .filter(|table| find_ch_table(table).is_some())
            .chain(BESIDE_THE_TELEMETRY)
            .collect();
        let Some((clickhouse, _)) = fresh_clickhouse_tables(&telemetry).await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("CLICKHOUSE_DATABASE", clickhouse.database()),
        ]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let owner = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, owner, Uuid::new_v4()).await?;
        let admin = master_admin_cookie(&pool, &env).await?;
        confirm_sessions(&pool, &env).await?;

        // Their project is made as its page shows, and so has the states, the severities and the
        // teams that a new project has.
        let projects = catalog.find_resource("project").ok_or("no projects")?;
        let examples = projects.examples();
        let create = examples.iter().find(|one| one.operation == "create");
        let create = create.and_then(|one| one.body.as_ref());
        let create = create.ok_or("nobody makes a project")?;
        let headers = [("cookie", cookie.as_str())];
        let made = post_json(&server.router, "/api/project", create, &headers).await?;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        let made = made.json()?;
        let project = id_of(&made).ok_or("no ID is answered")?.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let key = key_with(&server.router, &as_owner, &project, &["ProjectOwner"]).await?;
        let weak_key = ["ReadProjectLabel"];
        let weak_key = key_with(&server.router, &as_owner, &project, &weak_key).await?;
        Ok(Some(Self {
            server,
            pool,
            project,
            owner,
            cookie,
            admin,
            key,
            weak_key,
            _services: services,
            _clickhouse: clickhouse,
            _files: files,
        }))
    }

    /// The headers of somebody who may do what the page of `resource` shows: a key, or whom the
    /// resource is kept to.
    fn headers_for(&self, resource: &ReferenceResource) -> Vec<(&str, &str)> {
        let table = find_pg_table(&resource.table_name);
        let is_personal = PERSONAL.contains(&resource.table_name.as_str())
            || table.is_some_and(|table| is_api_excluded_permissions(table.read_permissions()));
        if is_master_admin_api_table(&resource.table_name) {
            vec![("cookie", self.admin.as_str())]
        } else if is_personal {
            vec![
                ("cookie", self.cookie.as_str()),
                ("tenantid", self.project.as_str()),
            ]
        } else {
            vec![("apikey", self.key.as_str())]
        }
    }

    async fn ask(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> TestResult<Answer> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        send(&self.server.router, request.body(body)?).await
    }
}

/// What an example says, and what the server is sent and answers in its place.
#[derive(Default)]
struct Known {
    /// The server's own ID of an example's record, and what else is another while the tests run.
    said: HashMap<String, String>,
    /// The IDs the pages show: whose page it is, and the record's number there.
    shown: HashMap<String, (usize, usize)>,
}

impl Known {
    /// `shown` with the server's own IDs in it; the IDs it has no record for are added to
    /// `unknown`.
    fn fill_in(&self, shown: &Value, unknown: &mut Vec<String>) -> Value {
        match shown {
            Value::String(text) => match self.said.get(text) {
                Some(said) => said.clone().into(),
                None => {
                    if self.shown.contains_key(text) {
                        unknown.push(text.clone());
                    }
                    shown.clone()
                }
            },
            Value::Array(items) => {
                let items = items.iter();
                items.map(|item| self.fill_in(item, unknown)).collect()
            }
            Value::Object(fields) => {
                let fields = fields.iter();
                let fields =
                    fields.map(|(name, value)| (name.clone(), self.fill_in(value, unknown)));
                Value::Object(fields.collect())
            }
            other => other.clone(),
        }
    }

    /// The path of an example, with the server's own IDs in it.
    fn path(&self, path: &str) -> String {
        let parts = path.split('/');
        let parts = parts.map(|part| self.said.get(part).map_or(part, String::as_str));
        parts.collect::<Vec<_>>().join("/")
    }
}

/// How `answered` is not what a page shows as `shown`: what is missing, or of another kind. A
/// list has the form of the first of those shown. With `may_be_empty`, what the page shows of
/// one record another one need not have.
fn difference(shown: &Value, answered: &Value, may_be_empty: bool) -> Option<String> {
    match (shown, answered) {
        (Value::Object(shown), Value::Object(answered)) => {
            shown
                .iter()
                .find_map(|(name, shown)| match answered.get(name) {
                    None => Some(format!("no {name}")),
                    Some(answered) if name == "_type" && shown != answered => {
                        Some(format!("a {answered}, not a {shown}"))
                    }
                    Some(answered) => difference(shown, answered, may_be_empty)
                        .map(|why| format!("{name}: {why}")),
                })
        }
        (Value::Array(shown), Value::Array(answered)) => {
            let form = shown.first()?;
            answered
                .iter()
                .find_map(|answered| difference(form, answered, may_be_empty))
        }
        (Value::String(_), Value::String(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::Bool(_), Value::Bool(_))
        | (Value::Null, Value::Null) => None,
        (_, Value::Null) if may_be_empty => None,
        // ClickHouse has an empty text where PostgreSQL has nothing.
        (_, Value::String(text)) if may_be_empty && text.is_empty() => None,
        (shown, answered) => Some(format!("{answered} where the page has {shown}")),
    }
}

/// Whether `answered` is what was `sent`: an object has all of it beside what the server adds,
/// and a number is the same however it is written.
fn holds(answered: &Value, sent: &Value) -> bool {
    match (sent, answered) {
        (Value::Object(sent), Value::Object(answered)) => sent.iter().all(|(name, sent)| {
            let answered = answered.get(name);
            answered.is_some_and(|answered| holds(answered, sent))
        }),
        (Value::Array(sent), Value::Array(answered)) => {
            let mut both = sent.iter().zip(answered);
            sent.len() == answered.len() && both.all(|(sent, answered)| holds(answered, sent))
        }
        (Value::Number(sent), Value::Number(answered)) => sent.as_f64() == answered.as_f64(),
        _ => sent == answered,
    }
}

/// The names of an object's fields.
fn names(of: &Value) -> BTreeSet<&str> {
    let fields = of.as_object().into_iter().flat_map(Map::keys);
    fields.map(String::as_str).collect()
}

/// What is wrong with the answer to the request of `example`, if anything is. The record of the
/// example has the ID `made`, once it is made: a list has it, as the page shows it.
fn answered_wrong(
    example: &ReferenceExample,
    shown: &Value,
    answer: &Answer,
    made: Option<&str>,
) -> Option<String> {
    let status = answer.status.as_u16();
    if status != 200 {
        return Some(format!("{status} {}", answer.body));
    }
    let Ok(answered) = answer.json() else {
        return Some(format!("no JSON: {}", answer.body));
    };
    let records = |answer: &Value| match example.operation {
        "list" => answer["data"].as_array().cloned().unwrap_or_default(),
        "get-item-by-id" => vec![answer.clone()],
        _ => Vec::new(),
    };
    // A read answers what it selects and no more.
    let selected = records(shown);
    let selected = selected.first().map(names);
    let more = records(&answered).iter().find_map(|record| {
        let answered = names(record);
        let is_right = selected.as_ref().is_none_or(|shown| *shown == answered);
        (!is_right).then(|| format!("{answered:?} is answered, not {selected:?}"))
    });
    let is_nothing_shown = names(shown).is_empty();
    more.or_else(|| {
        (is_nothing_shown && !names(&answered).is_empty())
            .then(|| format!("{answered} is answered"))
    })
    .or_else(|| {
        // A list and a grouped count have the records the server made by itself too.
        let is_of_many = matches!(example.operation, "list" | "count-by-group");
        difference(shown, &answered, is_of_many)
    })
    .or_else(|| {
        let made = made.filter(|_| example.operation == "list")?;
        let listed = records(&answered);
        match listed.iter().find(|record| id_of(record) == Some(made)) {
            Some(record) => difference(records(shown).first()?, record, false),
            None => Some("the record of the example is not in it".to_string()),
        }
    })
    .map(|why| format!("{why}: {answered}"))
}

/// A resource with its examples.
struct Page<'a> {
    resource: &'a ReferenceResource,
    examples: Vec<ReferenceExample>,
}

impl Page<'_> {
    fn example(&self, operation: &str) -> Option<&ReferenceExample> {
        self.examples.iter().find(|one| one.operation == operation)
    }

    /// The ID of the page's record number `index`, as its list shows it, or its create where
    /// nobody lists such records.
    fn id(&self, index: usize) -> Option<&str> {
        match self.example("list") {
            Some(list) => id_of(&list.answer["data"][index]),
            None => id_of(&self.example("create")?.answer).filter(|_| index == 0),
        }
    }
}

/// The ID of a record, in its envelope or not.
fn id_of(record: &Value) -> Option<&str> {
    let id = &record["_id"];
    id["value"].as_str().or(id.as_str())
}

/// Whether there are more records than the page of a list that `answer` is.
fn has_more(answer: &Answer) -> bool {
    let list = answer.json().unwrap_or_default();
    let listed = list["data"].as_array().map_or(0, Vec::len);
    list["count"].as_u64() > u64::try_from(listed).ok()
}

/// The create of a second record like the first, under another name and of `another_monitor`: a
/// status page shows each monitor once.
fn another(body: &Value, another_monitor: Option<&String>) -> Value {
    let mut body = body.clone();
    if let (Some(monitor), Some(other)) = (body["data"].get_mut("monitorId"), another_monitor) {
        *monitor = other.as_str().into();
    }
    for (field, second) in [("name", " 2"), ("assetKey", "_2")] {
        if let Some(name) = body["data"].get_mut(field) {
            let other = name.as_str().map(|name| format!("{name}{second}"));
            *name = other.into();
        }
    }
    body
}

/// What no test can send as an example says it: the address of a name that nobody looks up, and
/// times whose telemetry is past its keeping.
fn said_otherwise() -> [(&'static str, String); 5] {
    let hour = |time: DateTime<Utc>| time.format("%Y-%m-%dT%H:00:00.000Z").to_string();
    let now = Utc::now();
    [
        (
            "https://splunk.example.com:8088",
            "https://203.0.113.10:8088".to_string(),
        ),
        (
            "https://intel.example.com/botnet.txt",
            "https://203.0.113.11/botnet.txt".to_string(),
        ),
        ("2026-01-15T10:00:00.000Z", hour(now - TimeDelta::hours(1))),
        ("2026-01-15T10:30:00.000Z", hour(now)),
        ("2026-01-15T11:00:00.000Z", hour(now)),
    ]
}

/// A page whose record is not made, or not yet.
struct Left<'a> {
    page: &'a Page<'a>,
    why: String,
    /// The IDs it names that the server has no record for.
    waits_for: Vec<String>,
}

/// What the examples of every page are answered.
struct Asking<'a> {
    asked: &'a Asked,
    pages: &'a [Page<'a>],
    known: Known,
    /// The pages whose record is made, in the order they are.
    made: Vec<&'a Page<'a>>,
    wrong: Vec<String>,
}

impl<'a> Asking<'a> {
    fn new(asked: &'a Asked, pages: &'a [Page<'a>]) -> TestResult<Self> {
        let mut known = Known::default();
        for (place, page) in pages.iter().enumerate() {
            let ids = (0..3).filter_map(|index| Some((page.id(index)?.to_string(), index)));
            let shown = ids.map(|(id, index)| (id, (place, index)));
            known.shown.extend(shown);
        }
        for (path, id) in [
            ("project", asked.project.clone()),
            ("user", asked.owner.to_string()),
        ] {
            let page = pages.iter().find(|page| page.resource.path == path);
            let shown = page.and_then(|page| page.id(0));
            known.said.insert(shown.ok_or("no ID is shown")?.into(), id);
        }
        let otherwise = said_otherwise().into_iter();
        let otherwise = otherwise.map(|(shown, said)| (shown.to_string(), said));
        known.said.extend(otherwise);
        Ok(Self {
            asked,
            pages,
            known,
            made: Vec::new(),
            wrong: Vec::new(),
        })
    }

    fn page(&self, path: &str) -> Option<&'a Page<'a>> {
        self.pages.iter().find(|page| page.resource.path == path)
    }

    fn is_made(&self, page: &Page<'_>) -> bool {
        let mut made = self.made.iter();
        made.any(|made| made.resource.path == page.resource.path)
    }

    async fn happens_before(&self, operation: &str, page: &Page<'_>) -> TestResult {
        for (before, of, happens) in BEFORE {
            if (before, of) == (operation, page.resource.path.as_str()) {
                sqlx::query(happens).execute(&self.asked.pool).await?;
            }
        }
        Ok(())
    }

    /// Sends the create of `page` with `body`, whose record is known by the page's ID number
    /// `index` from then on. Why it is not made, if it is not.
    async fn create(
        &mut self,
        page: &Page<'_>,
        body: &Value,
        index: usize,
    ) -> TestResult<Option<String>> {
        let create = page.example("create").ok_or("nobody creates it")?;
        let path = &page.resource.path;
        self.happens_before("create", page).await?;
        let headers = self.asked.headers_for(page.resource);
        let asked = self.asked.ask("POST", &create.path, Some(body), &headers);
        let answer = asked.await?;
        let shown = self.known.fill_in(&create.answer, &mut Vec::new());
        if let Some(why) = answered_wrong(create, &shown, &answer, None) {
            return Ok(Some(format!("{why}\n   sent {body}")));
        }
        let answered = answer.json()?;
        // What was sent is answered as the page shows it.
        let sent = names(&body["data"]).into_iter();
        for name in sent.filter(|name| index == 0 && shown.get(*name).is_some()) {
            let (shown, answered) = (&shown[name], &answered[name]);
            if !holds(answered, shown) {
                let why = format!("{path} create: {name} is {answered}, not {shown}");
                self.wrong.push(why);
            }
        }
        let id = id_of(&answered).ok_or("no ID is answered")?;
        let shown = page.id(index).ok_or("no ID is shown")?;
        let said = self.known.said.entry(shown.to_string());
        said.or_insert_with(|| id.to_string());
        for (_, happens) in FROM_ELSEWHERE.iter().filter(|(of, _)| of == path) {
            sqlx::query(*happens).execute(&self.asked.pool).await?;
        }
        Ok(None)
    }

    /// Makes the second record of `page` too. Whether it is made.
    async fn create_another(&mut self, page: &Page<'_>) -> TestResult<bool> {
        let create = page.example("create").and_then(|one| one.body.as_ref());
        let body = create.ok_or("no body")?;
        let body = self.known.fill_in(body, &mut Vec::new());
        let monitor = self.page("monitor").and_then(|monitor| monitor.id(1));
        let monitor = monitor.and_then(|shown| self.known.said.get(shown));
        let body = another(&body, monitor);
        let why = self.create(page, &body, 1).await?;
        let path = &page.resource.path;
        let why = why.map(|why| format!("{path} create, once more: {why}"));
        let is_made = why.is_none();
        self.wrong.extend(why);
        Ok(is_made)
    }

    /// Stores the record of `page`, which nobody creates through the API, as OneUptime has it.
    /// Whether it is a record of PostgreSQL at all.
    async fn store(&mut self, page: &Page<'_>) -> TestResult<bool> {
        let Some(table) = find_pg_table(&page.resource.table_name) else {
            return Ok(false);
        };
        let (id, project) = (Uuid::new_v4(), Uuid::parse_str(&self.asked.project)?);
        let mut record = any_record(table, id, project, |column| {
            !column.nullable && column.default_value.is_none()
        });
        for relation in table.relations() {
            let column = relation.join_column.unwrap_or_default();
            let mut pages = self.pages.iter();
            let named = pages.find(|page| page.resource.table_name == relation.target_table);
            let named = named.and_then(|page| self.known.said.get(page.id(0)?));
            if let (Some(named), true) = (named, record.contains_key(column)) {
                record.insert(column.to_string(), named.clone().into());
            }
        }
        store_record(&self.asked.pool, table.table_name, &record).await?;
        let shown = page.id(0).ok_or("no ID is shown")?.to_string();
        self.known.said.insert(shown, id.to_string());
        Ok(true)
    }

    /// Makes the records that those `left` wait for and no page's create makes: the second one
    /// of a page, or one that OneUptime alone writes. Whether there is any.
    async fn make_what_they_name(&mut self, left: &[Left<'_>]) -> TestResult<bool> {
        let named: BTreeSet<&String> = left.iter().flat_map(|left| &left.waits_for).collect();
        let mut is_any_made = false;
        for id in named {
            let Some((place, index)) = self.known.shown.get(id).copied() else {
                continue;
            };
            let page = &self.pages[place];
            let is_made = match index {
                0 if page.example("create").is_none() => self.store(page).await?,
                1 if self.is_made(page) => self.create_another(page).await?,
                _ => false,
            };
            is_any_made |= is_made;
        }
        Ok(is_any_made)
    }

    /// Makes the records of `pages`, each after those it names. One that is refused is sent again
    /// once others are made, as a run needs its playbook's steps. Answers those that stay.
    async fn make_all(&mut self, pages: Vec<&'a Page<'a>>) -> TestResult<Vec<Left<'a>>> {
        let mut waiting = pages;
        loop {
            let before = waiting.len();
            let mut left = Vec::new();
            for page in waiting {
                let mut waits_for = Vec::new();
                let create = page.example("create").and_then(|one| one.body.as_ref());
                let body = self.known.fill_in(create.ok_or("no body")?, &mut waits_for);
                let why = if waits_for.is_empty() {
                    self.create(page, &body, 0).await?
                } else {
                    let places = waits_for.iter().filter_map(|id| self.known.shown.get(id));
                    let paths = places.map(|(place, _)| &self.pages[*place].resource.path);
                    let paths = paths.collect::<Vec<_>>();
                    Some(format!("names a record that is not made: {paths:?}"))
                };
                match why {
                    None => self.made.push(page),
                    Some(why) => left.push(Left {
                        page,
                        why,
                        waits_for,
                    }),
                }
            }
            let is_done = left.is_empty();
            if is_done || (left.len() == before && !self.make_what_they_name(&left).await?) {
                return Ok(left);
            }
            waiting = left.into_iter().map(|left| left.page).collect();
        }
    }

    /// Every create. A rule acts on the records that come after it, so it comes last.
    async fn creates(&mut self) -> TestResult {
        let pages = self.pages.iter().filter(|page| {
            page.example("create").is_some()
                && !needs_enterprise(page.resource)
                && !ASKS_A_CODE_HOST.contains(&page.resource.path.as_str())
        });
        let (rules, mut others): (Vec<_>, Vec<_>) =
            pages.partition(|page| page.resource.path.ends_with("-rule"));
        // The project is made first, and so deleted last: all it has goes with it. What it has
        // one of comes before anything makes that by itself. An episode comes after what is said
        // of an alert or an incident by itself: it passes its state and its people on to them.
        others.sort_by_key(|page| match page.resource.path.as_str() {
            "project" => 0,
            path if path.ends_with("-setting") => 1,
            path if path.contains("-episode") => 3,
            _ => 2,
        });
        let left = self.make_all(others).await?;
        let later = left.into_iter().map(|left| left.page);
        let left = self.make_all(later.chain(rules).collect()).await?;
        for Left { page, why, .. } in left {
            let why = format!("{} create: {why}", page.resource.path);
            self.wrong.push(why);
        }
        // The second record of a page is of a second monitor.
        let monitor = self.page("monitor").ok_or("no monitor")?;
        self.create_another(monitor).await?;
        Ok(())
    }

    /// Sends the example `operation` of `page`; what is wrong with the answer.
    async fn send(
        &self,
        page: &Page<'_>,
        example: &ReferenceExample,
    ) -> TestResult<Option<String>> {
        let body = example.body.as_ref();
        let body = body.map(|body| self.known.fill_in(body, &mut Vec::new()));
        let path = self.known.path(&example.path);
        let headers = self.asked.headers_for(page.resource);
        let ask = async |path: &str| {
            let asked = self
                .asked
                .ask(example.method, path, body.as_ref(), &headers);
            asked.await
        };
        let mut answer = ask(&path).await?;
        // The server writes some of its own meanwhile, such as the metrics of an SLO: they come
        // first, and can leave the example's no room on the page.
        if example.operation == "list" && has_more(&answer) {
            answer = ask(&path.replace("limit=10", "limit=1000")).await?;
        }
        let made = page.id(0).filter(|_| self.is_made(page));
        let made = made.and_then(|shown| self.known.said.get(shown));
        let why = answered_wrong(example, &example.answer, &answer, made.map(String::as_str));
        Ok(why.map(|why| {
            let (page, operation) = (&page.resource.path, example.operation);
            format!("{page} {operation}: {why}\n   sent {body:?}")
        }))
    }

    /// The reads of every page. A record that is not made cannot be read.
    async fn reads(&mut self) -> TestResult {
        let reads = self.pages.iter().flat_map(|page| {
            let examples = page.examples.iter();
            let reads = examples.filter(|example| match example.operation {
                "list" | "count" | "count-by-group" | "aggregate" => true,
                "get-item-by-id" => self.is_made(page),
                _ => false,
            });
            reads.map(move |read| (page, read))
        });
        let reads = reads.map(|(page, read)| self.send(page, read));
        let answers: Vec<_> = stream::iter(reads).buffered(AT_ONCE).collect().await;
        for answer in answers {
            self.wrong.extend(answer?);
        }
        Ok(())
    }

    /// `operation` on every record that is made, the last one first.
    async fn changes(&mut self, operation: &str) -> TestResult {
        for page in self.made.clone().into_iter().rev() {
            let Some(example) = page.example(operation) else {
                continue;
            };
            // A record takes the place of another one.
            if operation == "move" && !self.create_another(page).await? {
                continue;
            }
            self.happens_before(operation, page).await?;
            let why = self.send(page, example).await?;
            self.wrong.extend(why);
        }
        Ok(())
    }
}

/// Every example is sent to a server: the creates, each after those of the records it names,
/// then what reads them, what changes them and what deletes them.
#[test]
fn the_requests_of_the_examples_are_taken() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(asked) = Asked::start().await? else {
            return Ok(());
        };
        let catalog = catalog();
        let pages = catalog.resources.iter().map(|resource| Page {
            resource,
            examples: resource.examples(),
        });
        let pages: Vec<Page<'_>> = pages.collect();
        let mut asking = Asking::new(&asked, &pages)?;
        asking.creates().await?;
        asking.reads().await?;
        for operation in ["update", "move", "delete"] {
            asking.changes(operation).await?;
        }
        let (made, wrong) = (asking.made.len(), asking.wrong);
        assert!(
            wrong.is_empty(),
            "{made} made, {} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
        Ok(())
    })
}

/// The example's request with what its 400 is about.
fn asked_wrongly(example: &ReferenceExample, refusal: &Value) -> (String, Option<Value>) {
    let path = example.path.clone();
    let words = refusal["error"].as_str().unwrap_or_default();
    match example.operation {
        "list" => (
            path.replace("limit=10", "limit=10001"),
            example.body.clone(),
        ),
        "count" => (path, Some(json!({ "query": { "unknownField": "1" } }))),
        "get-item-by-id" if words.contains("unknownField") => {
            (path, Some(json!({ "select": { "unknownField": true } })))
        }
        "aggregate" => (path, Some(json!({ "aggregateBy": {} }))),
        "create" | "count-by-group" | "move" => (path, Some(json!({}))),
        // Something else than an ID in the address.
        _ => {
            let is_an_id = |part: &str| Uuid::parse_str(part).is_ok();
            let parts = path.split('/');
            let parts = parts.map(|part| if is_an_id(part) { "123" } else { part });
            let path = parts.collect::<Vec<_>>().join("/");
            (path, example.body.clone())
        }
    }
}

impl Asked {
    /// What is wrong with the server's refusal of `example`, which the page shows as `status`
    /// with `shown`, if anything is.
    async fn refused_wrong(
        &self,
        resource: &ReferenceResource,
        example: ReferenceExample,
        (status, shown): (u16, Value),
    ) -> TestResult<Option<String>> {
        let (path, body) = match status {
            400 => asked_wrongly(&example, &shown),
            _ => (example.path.clone(), example.body.clone()),
        };
        let headers = match status {
            401 => Vec::new(),
            422 => vec![("apikey", self.weak_key.as_str())],
            _ => self.headers_for(resource),
        };
        let asked = self.ask(example.method, &path, body.as_ref(), &headers);
        let answer = asked.await?;
        let why = not_refused_as_shown(&example, status, &answer);
        Ok(why.map(|why| format!("{}: {why}", resource.path)))
    }
}

/// How the server's `answer` is not the refusal with `status` that a page shows of `example`.
fn not_refused_as_shown(
    example: &ReferenceExample,
    status: u16,
    answer: &Answer,
) -> Option<String> {
    let mut refusals = example.refusals.iter();
    let shown = refusals.find(|(shown, _)| *shown == status);
    let is_right = shown.is_some_and(|(_, shown)| {
        let says = |answered: &Value| {
            let mut words = names(shown).into_iter();
            words.all(|name| shown[name] == answered[name])
        };
        answer.status.as_u16() == status && answer.json().is_ok_and(|answered| says(&answered))
    });
    let (operation, given, body) = (example.operation, answer.status, &answer.body);
    (!is_right).then(|| format!("{operation} is answered {given} {body}, not {shown:?}"))
}

/// Each refusal a page shows is the server's: the status, and the words.
#[test]
fn the_refusals_of_the_examples_are_the_servers() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(asked) = Asked::start().await? else {
            return Ok(());
        };
        let catalog = catalog();
        let cases = catalog.resources.iter().flat_map(|resource| {
            // The three routes of on-call have a test of their own.
            let examples = resource.examples().into_iter().filter(|example| {
                !matches!(example.operation, "read-layers" | "save-layers" | "end-now")
            });
            examples.flat_map(move |example| {
                let mut refusals = example.refusals.clone();
                // The labels are what the weak key may read.
                let is_a_read = !matches!(example.operation, "create" | "update" | "delete");
                refusals
                    .retain(|(status, _)| *status != 422 || resource.path != "label" || !is_a_read);
                // Without the license, that is what is said first.
                if refusals.iter().any(|(status, _)| *status == 402) {
                    refusals.retain(|(status, _)| *status == 402);
                }
                let refusals = refusals.into_iter();
                refusals.map(move |refusal| (resource, example.clone(), refusal))
            })
        });
        let cases = cases
            .map(|(resource, example, refusal)| asked.refused_wrong(resource, example, refusal));
        let answers: Vec<_> = stream::iter(cases).buffered(AT_ONCE).collect().await;
        let mut wrong = Vec::new();
        for answer in answers {
            wrong.extend(answer?);
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
        Ok(())
    })
}

/// The routes on-call alone has: a schedule's layers are read and saved, and an override that is
/// under way is ended.
#[test]
fn the_routes_of_on_call_answer_as_their_pages_show() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(asked) = Asked::start().await? else {
            return Ok(());
        };
        let catalog = catalog();
        let pages = [
            "project",
            "user",
            "on-call-duty-policy-schedule",
            "on-call-duty-policy-schedule-layer",
            "on-call-duty-policy-schedule-layer-user",
            "on-call-duty-policy-user-override",
        ];
        let pages = pages.into_iter().filter_map(|path| {
            let resource = catalog.find_resource(path)?;
            let examples = resource.examples();
            Some(Page { resource, examples })
        });
        let pages: Vec<Page<'_>> = pages.collect();
        let [_, _, schedule, layer, layer_user, override_] = pages.as_slice() else {
            return Err("a page is missing".into());
        };

        // A schedule of two layers, with somebody in the first.
        let mut asking = Asking::new(&asked, &pages)?;
        let left = asking.make_all(vec![schedule, layer, layer_user]).await?;
        assert!(left.is_empty() && asking.create_another(layer).await?);
        let read = schedule.example("read-layers").ok_or("no read")?;
        let save = schedule.example("save-layers").ok_or("no save")?;
        let why = asking.send(schedule, read).await?;
        asking.wrong.extend(why);
        let headers = asked.headers_for(schedule.resource);
        let path = |example: &ReferenceExample| asking.known.path(&example.path);
        let layers = asked.ask("GET", &path(read), None, &headers).await?;
        let mut layers = layers.json()?;
        let deleted = layers["layers"].as_array_mut().and_then(Vec::pop);
        layers["deletedLayerIds"] = json!([deleted.ok_or("no layers")?["layerId"]]);
        let saved = asked
            .ask("POST", &path(save), Some(&layers), &headers)
            .await?;
        let mut wrong = Vec::new();
        wrong.extend(answered_wrong(save, &save.answer, &saved, None));

        // Its refusals. The second save is made to layers that have changed since.
        let nobodys = Uuid::new_v4().to_string();
        let shown = schedule.id(0).ok_or("no ID is shown")?;
        for (example, status) in [
            (read, 400),
            (read, 401),
            (read, 404),
            (save, 400),
            (save, 401),
            (save, 404),
            (save, 409),
        ] {
            let path = match (example.operation, status) {
                ("read-layers", 400) => example.path.replace(shown, "123"),
                (_, 404) => example.path.replace(shown, &nobodys),
                _ => path(example),
            };
            let body = (example.method == "POST").then(|| match status {
                400 => json!({ "layers": [] }),
                _ => layers.clone(),
            });
            let headers = if status == 401 {
                &[][..]
            } else {
                headers.as_slice()
            };
            let answer = asked.ask(example.method, &path, body.as_ref(), headers);
            wrong.extend(not_refused_as_shown(example, status, &answer.await?));
        }

        // An override that began half an hour ago.
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "overrideUserId", "startsAt", "endsAt", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, NOW() - INTERVAL '30 minutes', NOW() + INTERVAL '2 hours', NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(Uuid::parse_str(&asked.project)?)
        .bind(asked.owner)
        .execute(&asked.pool)
        .await?;
        let end = override_.example("end-now").ok_or("no end")?;
        let shown = override_.id(0).ok_or("no ID is shown")?;
        let path = end.path.replace(shown, &id.to_string());
        let ended = asked.ask(end.method, &path, None, &headers).await?;
        wrong.extend(answered_wrong(end, &end.answer, &ended, None));
        let is_over = [
            (400, path.clone(), headers.as_slice()),
            (401, path, &[]),
            (404, end.path.replace(shown, &nobodys), headers.as_slice()),
        ];
        for (status, path, headers) in is_over {
            let answer = asked.ask(end.method, &path, None, headers).await?;
            wrong.extend(not_refused_as_shown(end, status, &answer));
        }
        wrong.append(&mut asking.wrong);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        Ok(())
    })
}
