//! What the API reference shows of each resource, asked of the server as `ou_app::compose`
//! builds it (#16979): the fields are the API description's, the requests of the examples are
//! taken, what is answered has the form the page shows, and a refusal has its words.

use std::collections::{BTreeSet, HashMap};

use axum::body::Body;
use axum::http::Request;
use futures::stream::{self, StreamExt};
use ou_app::AppServer;
use ou_codegen::{generate_openapi_spec, OpenApiBuildOptions};
use ou_frontend_host::api_reference::{
    is_master_admin_api_table, ReferenceCatalog, ReferenceExample, ReferenceField,
    ReferenceResource,
};
use ou_schema_ir::{find_pg_table, is_api_excluded_permissions};
use serde_json::{json, Map, Value};
use tempfile::TempDir;
use uuid::Uuid;

use crate::reference_answers::key_with;
use crate::support::{
    compose, image, master_admin_cookie, mounted, on_a_stack_of_its_own, send, signed_in_owner,
    Answer, Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("reference-examples-", "encryption-0123456789");

/// How many requests are under way at once.
const AT_ONCE: usize = 8;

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
            // keeps for itself too.
            let shown = fields
                .iter()
                .filter(|field| !who_may(field).is_empty() && field.kind != "Entity")
                .map(|field| field.name);
            let described = described.keys().map(String::as_str);
            let described = described.filter(|name| !matches!(*name, "deletedAt" | "version"));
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

/// A server with a project, and those who ask it.
struct Asked {
    server: AppServer,
    project: String,
    owner: Uuid,
    /// The cookies of the project's owner and of a master admin.
    cookie: String,
    admin: String,
    /// A key that may do all in the project, and one that may read its labels.
    key: String,
    weak_key: String,
    _services: Services,
    _files: TempDir,
}

impl Asked {
    async fn start() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let [owner, project] = [Uuid::new_v4(), Uuid::new_v4()];
        let cookie = signed_in_owner(&pool, &env, owner, project).await?;
        let admin = master_admin_cookie(&pool, &env).await?;
        let project = project.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let key = key_with(&server.router, &as_owner, &project, &["ProjectOwner"]).await?;
        let weak_key = ["ReadProjectLabel"];
        let weak_key = key_with(&server.router, &as_owner, &project, &weak_key).await?;
        Ok(Some(Self {
            server,
            project,
            owner,
            cookie,
            admin,
            key,
            weak_key,
            _services: services,
            _files: files,
        }))
    }

    /// The headers of somebody who may do what the page of `resource` shows: a key, or whom the
    /// resource is kept to.
    fn headers_for(&self, resource: &ReferenceResource) -> Vec<(&str, &str)> {
        let table = find_pg_table(&resource.table_name);
        if is_master_admin_api_table(&resource.table_name) {
            vec![("cookie", self.admin.as_str())]
        } else if table.is_some_and(|table| is_api_excluded_permissions(table.read_permissions())) {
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

/// The records of the examples that the server has, by the ID an example names them with.
#[derive(Default)]
struct Known(HashMap<String, String>);

impl Known {
    /// `shown` with the server's own IDs in it; the IDs it has no record for are added to
    /// `unknown`.
    fn fill_in(&self, shown: &Value, unknown: &mut Vec<String>) -> Value {
        match shown {
            Value::String(text) => self.fill_in_text(text, unknown).into(),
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

    fn fill_in_text(&self, text: &str, unknown: &mut Vec<String>) -> String {
        let is_an_id = text.len() == 36 && Uuid::parse_str(text).is_ok();
        match self.0.get(text) {
            Some(id) => id.clone(),
            None => {
                if is_an_id {
                    unknown.push(text.to_string());
                }
                text.to_string()
            }
        }
    }

    /// The path of an example, with the server's own IDs in it.
    fn path(&self, path: &str) -> String {
        let parts = path.split('/');
        let parts = parts.map(|part| self.0.get(part).map_or(part, String::as_str));
        parts.collect::<Vec<_>>().join("/")
    }
}

/// How `answered` is not what a page shows as `shown`: what is missing, or of another kind. A
/// list has the form of the first of those shown.
fn difference(shown: &Value, answered: &Value) -> Option<String> {
    match (shown, answered) {
        (Value::Object(shown), Value::Object(answered)) => {
            shown
                .iter()
                .find_map(|(name, shown)| match answered.get(name) {
                    None => Some(format!("no {name}")),
                    Some(answered) if name == "_type" && shown != answered => {
                        Some(format!("a {answered}, not a {shown}"))
                    }
                    Some(answered) => {
                        difference(shown, answered).map(|why| format!("{name}: {why}"))
                    }
                })
        }
        (Value::Array(shown), Value::Array(answered)) => {
            let form = shown.first()?;
            answered
                .iter()
                .find_map(|answered| difference(form, answered))
        }
        (Value::String(_), Value::String(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::Bool(_), Value::Bool(_))
        | (Value::Null, Value::Null) => None,
        (shown, answered) => Some(format!("{answered} where the page has {shown}")),
    }
}

/// The names of an object's fields.
fn names(of: &Value) -> BTreeSet<&str> {
    let fields = of.as_object().into_iter().flat_map(Map::keys);
    fields.map(String::as_str).collect()
}

/// What is wrong with the answer to the request of `example`, if anything is.
fn answered_wrong(example: &ReferenceExample, shown: &Value, answer: &Answer) -> Option<String> {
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
    .or_else(|| difference(shown, &answered).map(|why| format!("{why}: {answered}")))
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

    /// The ID of the page's record number `index`, as its list shows it.
    fn id(&self, index: usize) -> Option<&str> {
        let list = self.example("list")?;
        id_of(&list.answer["data"][index])
    }
}

/// The ID of a record, in its envelope or not.
fn id_of(record: &Value) -> Option<&str> {
    let id = &record["_id"];
    id["value"].as_str().or(id.as_str())
}

/// The create of a second record like the first, under another name.
fn another(body: &Value) -> Value {
    let mut body = body.clone();
    if let Some(name) = body["data"].get_mut("name") {
        let other = name.as_str().map(|name| format!("{name} 2"));
        *name = other.into();
    }
    body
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
        for (path, id) in [
            ("project", asked.project.clone()),
            ("user", asked.owner.to_string()),
        ] {
            let page = pages.iter().find(|page| page.resource.path == path);
            let shown = page.and_then(|page| page.id(0));
            known.0.insert(shown.ok_or("no ID is shown")?.into(), id);
        }
        Ok(Self {
            asked,
            pages,
            known,
            made: Vec::new(),
            wrong: Vec::new(),
        })
    }

    /// Sends the create of `page` with `body`, whose record is known by the page's ID number
    /// `index` from then on. Whether it is made.
    async fn create(&mut self, page: &Page<'_>, body: &Value, index: usize) -> TestResult<bool> {
        let create = page.example("create").ok_or("nobody creates it")?;
        let path = &page.resource.path;
        let headers = self.asked.headers_for(page.resource);
        let asked = self.asked.ask("POST", &create.path, Some(body), &headers);
        let answer = asked.await?;
        let shown = self.known.fill_in(&create.answer, &mut Vec::new());
        if let Some(why) = answered_wrong(create, &shown, &answer) {
            let why = format!("{path} create: {why}\n   sent {body}");
            self.wrong.push(why);
            return Ok(false);
        }
        let answered = answer.json()?;
        // What was sent is answered as the page shows it.
        let sent = names(&body["data"]).into_iter();
        for name in sent.filter(|name| index == 0 && shown.get(*name).is_some()) {
            if shown[name] != answered[name] {
                let (shown, answered) = (&shown[name], &answered[name]);
                let why = format!("{path} create: {name} is {answered}, not {shown}");
                self.wrong.push(why);
            }
        }
        let id = id_of(&answered).ok_or("no ID is answered")?;
        let shown = page.id(index).ok_or("no ID is shown")?;
        let known = self.known.0.entry(shown.to_string());
        known.or_insert_with(|| id.to_string());
        Ok(true)
    }

    /// Makes the second record of `page` too.
    async fn create_another(&mut self, page: &Page<'_>) -> TestResult<bool> {
        let create = page.example("create").and_then(|one| one.body.as_ref());
        let body = self
            .known
            .fill_in(create.ok_or("no body")?, &mut Vec::new());
        self.create(page, &another(&body), 1).await
    }

    /// Makes the records of `pages` that name none but known ones; answers the others, and the
    /// IDs they wait for.
    async fn create_those_that_can(
        &mut self,
        pages: Vec<&'a Page<'a>>,
    ) -> TestResult<(Vec<&'a Page<'a>>, Vec<String>)> {
        let mut later = Vec::new();
        let mut waits_for = Vec::new();
        for page in pages {
            let mut unknown = Vec::new();
            let create = page.example("create").and_then(|one| one.body.as_ref());
            let body = self.known.fill_in(create.ok_or("no body")?, &mut unknown);
            if !unknown.is_empty() {
                waits_for.append(&mut unknown);
                later.push(page);
            } else if self.create(page, &body, 0).await? {
                self.made.push(page);
            }
        }
        Ok((later, waits_for))
    }

    /// Every create, each after those of the records it names.
    async fn creates(&mut self) -> TestResult {
        let pages = self.pages.iter();
        let mut waiting: Vec<_> = pages
            .filter(|page| page.example("create").is_some())
            .collect();
        while !waiting.is_empty() {
            let before = waiting.len();
            let (later, waits_for) = self.create_those_that_can(waiting).await?;
            waiting = later;
            if waiting.len() < before {
                continue;
            }
            // A link leads from one record to another of its kind.
            let mut is_another_made = false;
            for page in self.made.clone() {
                let id = page.id(1).unwrap_or_default().to_string();
                if waits_for.contains(&id) {
                    is_another_made |= self.create_another(page).await?;
                }
            }
            if !is_another_made {
                let left = waiting.iter().map(|page| page.resource.path.as_str());
                let left = left.collect::<Vec<_>>();
                let why = format!("name a record that is not made: {left:?}");
                self.wrong.push(why);
                break;
            }
        }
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
        let asked = self
            .asked
            .ask(example.method, &path, body.as_ref(), &headers);
        let answer = asked.await?;
        let why = answered_wrong(example, &example.answer, &answer);
        Ok(why.map(|why| {
            let (page, operation) = (&page.resource.path, example.operation);
            format!("{page} {operation}: {why}\n   sent {body:?}")
        }))
    }

    /// The reads of every page. A record that is not made cannot be read.
    async fn reads(&mut self) -> TestResult {
        let is_made = |page: &Page<'_>| {
            let mut made = self.made.iter();
            made.any(|made| made.resource.path == page.resource.path)
        };
        let reads = self.pages.iter().flat_map(|page| {
            let examples = page.examples.iter();
            let reads = examples.filter(|example| match example.operation {
                "list" | "count" | "count-by-group" | "aggregate" => true,
                "get-item-by-id" => is_made(page),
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
        "aggregate" => (path, Some(json!({ "aggregateBy": {} }))),
        "create" if words.starts_with("Invalid request body") => (path, Some(json!({}))),
        "create" => (path, Some(json!({ "data": {} }))),
        "count-by-group" | "move" => (path, Some(json!({}))),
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
        let made = asking.create_those_that_can(vec![schedule, layer, layer_user]);
        let (left, _) = made.await?;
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
        wrong.extend(answered_wrong(save, &save.answer, &saved));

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
        let pool = asked._services.db.connect().await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "overrideUserId", "startsAt", "endsAt", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, NOW() - INTERVAL '30 minutes', NOW() + INTERVAL '2 hours', NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(Uuid::parse_str(&asked.project)?)
        .bind(asked.owner)
        .execute(&pool)
        .await?;
        let end = override_.example("end-now").ok_or("no end")?;
        let shown = override_.id(0).ok_or("no ID is shown")?;
        let path = end.path.replace(shown, &id.to_string());
        let ended = asked.ask(end.method, &path, None, &headers).await?;
        wrong.extend(answered_wrong(end, &end.answer, &ended));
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
