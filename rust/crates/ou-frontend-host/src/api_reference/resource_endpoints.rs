//! The operations of a resource, as its page shows them and the tests send them: what each one
//! takes, a request, what the server answers it, and what it refuses, in the server's own words.

use super::catalog::{is_master_admin_api_table, ReferenceResource, ResourceTable};
use super::request_examples::Sample;
use super::resource_examples::ResourceExamples;
use super::resource_fields::ReferenceField;
use ou_db_pg::enterprise_features::COMMUNITY_EDITION_MESSAGE;
use ou_db_pg::table_permission::{missing_permission_refusal, missing_table_permission_refusal};
use ou_db_pg::{list_order_spec, validate_uuid, DatabaseRequestType};
use ou_schema_ir::{find_pg_table, is_api_excluded_permissions, permission_title};
use serde::Serialize;
use serde_json::{json, Value};

/// The day the example of an aggregate looks at.
const AGGREGATED_DAY: [&str; 2] = ["2026-01-15T00:00:00.000Z", "2026-01-16T00:00:00.000Z"];

/// The records that come about in another way than a create here: a security key is registered
/// with the browser it is in, a network endpoint is seen on a device, and a runbook's run is
/// started as the runbook.
const NOT_CREATED: [&str; 3] = ["UserWebAuthn", "NetworkEndpoint", "RunbookExecution"];

/// The records that nobody deletes here: OneUptime takes its rules out of a web ACL first, which
/// the Blocklist page's Remove does.
const NOT_DELETED: [&str; 1] = ["SecurityBlockCloudWaf"];

const OF_ONE_PERSON: &str =
    "AI conversations are personal and can only be accessed by the user who created them.";

/// The records that only the person who has them reads, and what a key is told.
const PERSONAL: [(&str, &str); 4] = [
    ("AIConversation", OF_ONE_PERSON),
    ("AIConversationMessage", OF_ONE_PERSON),
    ("AIRunEvent", OF_ONE_PERSON),
    (
        "AIRun",
        "AI runs are personal and can only be accessed by the user who created them.",
    ),
];

/// The table of what happened to an exception, which is read by the exception it is of.
const EXCEPTION_ACTIVITY: &str = "TelemetryExceptionActivity";

/// A field a request takes.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Parameter {
    name: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    /// The words that say what it does.
    description_key: &'static str,
    /// The guide that says more.
    more: Option<GuideLink>,
}

/// A section of the data types guide, and the words that link there.
#[derive(Debug, Clone, Serialize)]
pub(super) struct GuideLink {
    section: &'static str,
    words: &'static str,
}

/// Fields a request takes in one place: its address, its query or its body.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ParameterList {
    heading_key: &'static str,
    items: Vec<Parameter>,
}

/// Another route that does the same, for clients that cannot send the method.
#[derive(Debug, Clone)]
pub(super) struct AlternativeRoute {
    /// The words that say so.
    pub(super) words: &'static str,
    pub(super) route: &'static str,
}

/// An operation refused: the status, and the answer's body.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Refusal {
    pub(super) status: u16,
    pub(super) body: Sample,
}

/// An operation of a resource.
#[derive(Debug, Clone)]
pub(super) struct Operation {
    /// Its name, which is its place on the page.
    pub(super) name: &'static str,
    /// What the keys of its words begin with: `pages.model.create`.
    pub(super) words: &'static str,
    pub(super) method: &'static str,
    /// Whether it answers `GET` as well.
    pub(super) answers_get: bool,
    /// Its address under the resource's, `:id` for the record.
    pub(super) route: &'static str,
    /// What the example's address asks for.
    pub(super) page_query: &'static str,
    pub(super) takes: Vec<ParameterList>,
    pub(super) alternative: Option<AlternativeRoute>,
    /// The words on what it refuses, where there is more to say than a status.
    pub(super) refusal_keys: Vec<&'static str>,
    pub(super) body: Option<Sample>,
    pub(super) answer: Sample,
    pub(super) refusals: Vec<Refusal>,
}

/// An operation with the example's request and answers, for the tests that send it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferenceExample {
    /// `list`, `get-item-by-id`, `count`, `create`...
    pub operation: &'static str,
    /// The request's method.
    pub method: &'static str,
    /// The request's address, from `/api` on.
    pub path: String,
    /// The request's body, if it has one.
    pub body: Option<Value>,
    /// What the page says is answered.
    pub answer: Value,
    /// The refusals the page shows, each with its status.
    pub refusals: Vec<(u16, Value)>,
}

const fn parameter(
    name: &'static str,
    kind: &'static str,
    description_key: &'static str,
) -> Parameter {
    Parameter {
        name,
        kind,
        description_key,
        more: None,
    }
}

const QUERY: Parameter = Parameter {
    more: Some(GuideLink {
        section: "queries",
        words: "pages.model.checkQueriesLink",
    }),
    ..parameter("query", "query", "pages.model.queryFilterDescription")
};
const SELECT: Parameter = Parameter {
    more: Some(GuideLink {
        section: "select",
        words: "pages.model.checkSelectLink",
    }),
    ..parameter("select", "select", "pages.model.selectFieldsDescription")
};
const SORT: Parameter = Parameter {
    more: Some(GuideLink {
        section: "sort",
        words: "pages.model.checkSortLink",
    }),
    ..parameter("sort", "sort", "pages.model.sortDescription")
};

fn in_the_address(description_key: &'static str) -> ParameterList {
    ParameterList {
        heading_key: "pages.model.pathParameters",
        items: vec![parameter("id", "text", description_key)],
    }
}

fn in_the_body(items: Vec<Parameter>) -> ParameterList {
    ParameterList {
        heading_key: "pages.model.requestBody",
        items,
    }
}

fn in_the_body_if_wanted(items: Vec<Parameter>) -> ParameterList {
    ParameterList {
        heading_key: "pages.model.optionalRequestBody",
        items,
    }
}

fn plain(value: impl Into<Value>) -> Sample {
    Sample::Plain(value.into())
}

fn refused(status: u16, words: impl Into<String>) -> Refusal {
    Refusal {
        status,
        body: Sample::object([("error", plain(words.into()))]),
    }
}

/// A refusal of a route that says why in `message`.
fn refused_in_message(status: u16, words: &str) -> Refusal {
    Refusal {
        status,
        body: Sample::object([("message", plain(words))]),
    }
}

/// What an address with something else than an ID in it is told.
fn no_id() -> String {
    let refusal = validate_uuid("123").err();
    refusal
        .map(|refusal| refusal.to_string())
        .unwrap_or_default()
}

impl ReferenceResource {
    /// The permissions any one of which allows `operation`, on a resource of these `fields`. A
    /// create or an update nobody may send a field of is not one the API offers, nor is a create
    /// or a delete that is always refused.
    pub(super) fn permissions(
        &self,
        operation: DatabaseRequestType,
        fields: &[ReferenceField],
    ) -> &'static [&'static str] {
        let is_offered = match operation {
            DatabaseRequestType::Create => {
                fields.iter().any(|field| !field.create.is_empty())
                    && !NOT_CREATED.contains(&self.table_name.as_str())
            }
            DatabaseRequestType::Update => fields.iter().any(|field| !field.update.is_empty()),
            DatabaseRequestType::Delete => !NOT_DELETED.contains(&self.table_name.as_str()),
            DatabaseRequestType::Read => true,
        };
        if is_offered {
            self.table.permissions(operation)
        } else {
            &[]
        }
    }

    /// Every operation the resource's page shows, with its example.
    pub fn examples(&self) -> Vec<ReferenceExample> {
        let fields = self.fields();
        let operations = Operations::new(self, &fields);
        let id = operations.examples.id(0);
        let operations = operations.all().into_iter();
        operations
            .map(|operation| ReferenceExample {
                operation: operation.name,
                method: operation.method,
                path: operation.address(self, &id),
                body: operation.body.as_ref().map(Sample::to_value),
                answer: operation.answer.to_value(),
                refusals: operation
                    .refusals
                    .iter()
                    .map(|refusal| (refusal.status, refusal.body.to_value()))
                    .collect(),
            })
            .collect()
    }
}

impl Operation {
    /// The address of the example's request, from `/api` on, for the record `id`.
    pub(super) fn address(&self, resource: &ReferenceResource, id: &str) -> String {
        let route = self.route.replace(":id", id);
        format!("/api{}{route}{}", resource.crud_api_path, self.page_query)
    }
}

/// The operations of one resource.
pub(super) struct Operations<'a> {
    resource: &'a ReferenceResource,
    fields: &'a [ReferenceField],
    pub(super) examples: ResourceExamples<'a>,
}

impl<'a> Operations<'a> {
    /// The operations of `resource`, whose fields are `fields`.
    pub(super) fn new(resource: &'a ReferenceResource, fields: &'a [ReferenceField]) -> Self {
        Self {
            resource,
            fields,
            examples: ResourceExamples::new(resource, fields),
        }
    }

    /// Every operation, in the page's order.
    pub(super) fn all(&self) -> Vec<Operation> {
        let is_offered = |operation| !self.resource.permissions(operation, self.fields).is_empty();
        let mut all = Vec::new();
        if is_offered(DatabaseRequestType::Read) {
            all.extend([self.list(), self.get_item(), self.count()]);
            all.extend(self.count_by_group());
            all.extend(self.aggregate());
        }
        if is_offered(DatabaseRequestType::Create) {
            all.push(self.create());
        }
        if is_offered(DatabaseRequestType::Update) {
            all.push(self.update());
        }
        if is_offered(DatabaseRequestType::Delete) {
            all.push(self.delete());
        }
        all.extend(self.move_in_list());
        all.extend(self.of_this_resource_alone());
        all
    }

    fn is_telemetry(&self) -> bool {
        matches!(self.resource.table, ResourceTable::Telemetry(_))
    }

    /// The refusals of `operation`: `bad_request` with its 400, a request without a key, a
    /// record that is not there if the operation is about one, and a key without the permission.
    fn refusals(
        &self,
        operation: DatabaseRequestType,
        bad_request: String,
        is_about_a_record: bool,
    ) -> Vec<Refusal> {
        let name = self.resource.table.singular_name();
        let permissions = self.resource.table.permissions(operation);
        let mut refusals = vec![refused(400, bad_request)];
        if !permissions.contains(&"Public") {
            refusals.push(refused(
                401,
                format!(
                    "Authenticated user or a valid API key is needed to {} record of {name}.",
                    operation.verb()
                ),
            ));
        }
        let is_a_write = matches!(
            operation,
            DatabaseRequestType::Create | DatabaseRequestType::Update
        );
        if is_a_write && self.resource.needs_enterprise {
            refusals.push(refused(402, COMMUNITY_EDITION_MESSAGE));
        }
        if is_about_a_record {
            refusals.push(refused(404, format!("{name} not found.")));
        }
        let is_open = ["Public", "AuthenticatedRequest"]
            .iter()
            .any(|everybody| permissions.contains(everybody));
        let is_kept_to_permissions = !is_open
            && !is_api_excluded_permissions(permissions)
            && !is_master_admin_api_table(&self.resource.table_name);
        if is_kept_to_permissions {
            refusals.push(refused(422, self.missing_permission(operation)));
        }
        refusals
    }

    /// What a key that may not do `operation` is told.
    fn missing_permission(&self, operation: DatabaseRequestType) -> String {
        let permissions = self.resource.table.permissions(operation);
        match self.resource.table {
            ResourceTable::Records(table) => {
                let mut personal = PERSONAL.iter();
                let personal = personal.find(|(name, _)| *name == table.table_name);
                if let (DatabaseRequestType::Read, Some((_, words))) = (operation, personal) {
                    return (*words).to_string();
                }
                // Everybody signed in may do it with their own: a key is nobody.
                if permissions.contains(&"CurrentUser") {
                    let (verb, name) = (operation.verb(), table.singular_name);
                    return format!("A user session is required to {verb} {name}.");
                }
                let of_the_exception = (table.table_name == EXCEPTION_ACTIVITY)
                    .then(|| find_pg_table("TelemetryException"))
                    .flatten();
                let table = of_the_exception.unwrap_or(table);
                missing_table_permission_refusal(table, operation, permissions, None)
            }
            ResourceTable::Telemetry(table) => {
                let titled = permissions.iter();
                let titled = titled.filter_map(|name| Some((*name, permission_title(name)?)));
                missing_permission_refusal(
                    operation.verb(),
                    &ou_analytics_api::scope::records_in_sentence(table),
                    &titled.collect::<Vec<_>>(),
                    None,
                )
            }
        }
    }

    /// What a query by a field there is none of is told.
    fn no_such_field(&self) -> String {
        const FIELD: &str = "unknownField";
        match self.resource.table {
            ResourceTable::Records(table) if table.table_name == EXCEPTION_ACTIVITY => {
                "Name the exception whose activity to read: telemetryExceptionId, one id or a list of ids.".to_string()
            }
            ResourceTable::Records(table) => format!(
                "Invalid column on {} - {FIELD}. Column does not exist.",
                table.singular_name
            ),
            ResourceTable::Telemetry(_) => format!("Unknown column: {FIELD}"),
        }
    }

    fn list(&self) -> Operation {
        let mut body = vec![
            ("select".to_string(), self.examples.select()),
            ("query".to_string(), self.examples.query()),
        ];
        body.extend(self.examples.sort().map(|sort| ("sort".to_string(), sort)));
        let records: Vec<Sample> = (0..3).map(|index| self.examples.record(index)).collect();
        let mut answer = vec![
            ("data".to_string(), Sample::List(records)),
            ("count".to_string(), plain(3)),
            ("skip".to_string(), plain(0)),
            ("limit".to_string(), plain(10)),
        ];
        if self.is_telemetry() {
            answer.push(("hasMore".to_string(), plain(false)));
        }
        let too_many = "Limit should be less than 10000".to_string();
        Operation {
            name: "list",
            words: "pages.model.list",
            method: "POST",
            answers_get: true,
            route: "/get-list",
            page_query: "?skip=0&limit=10",
            takes: vec![
                ParameterList {
                    heading_key: "pages.model.optionalQueryParams",
                    items: vec![
                        parameter("limit", "number", "pages.model.limitDescription"),
                        parameter("skip", "number", "pages.model.skipDescription"),
                    ],
                },
                in_the_body_if_wanted(vec![QUERY, SELECT, SORT]),
            ],
            alternative: None,
            refusal_keys: Vec::new(),
            body: Some(Sample::Object(body)),
            answer: Sample::Object(answer),
            refusals: self.refusals(DatabaseRequestType::Read, too_many, false),
        }
    }

    fn get_item(&self) -> Operation {
        // Telemetry has no row with an ID that is none, and says so.
        let bad_request = if self.is_telemetry() {
            self.no_such_field()
        } else {
            no_id()
        };
        Operation {
            name: "get-item-by-id",
            words: "pages.model.getItem",
            method: "POST",
            answers_get: true,
            route: "/:id/get-item",
            page_query: "",
            takes: vec![
                in_the_address("pages.model.idDescription"),
                in_the_body_if_wanted(vec![SELECT]),
            ],
            alternative: None,
            refusal_keys: Vec::new(),
            body: Some(Sample::object([("select", self.examples.select())])),
            answer: self.examples.record(0),
            refusals: self.refusals(DatabaseRequestType::Read, bad_request, true),
        }
    }

    fn count(&self) -> Operation {
        Operation {
            name: "count",
            words: "pages.model.count",
            method: "POST",
            answers_get: false,
            route: "/count",
            page_query: "",
            takes: vec![in_the_body_if_wanted(vec![QUERY])],
            alternative: None,
            refusal_keys: Vec::new(),
            body: Some(Sample::object([("query", self.examples.query())])),
            answer: Sample::object([("count", plain(107))]),
            refusals: self.refusals(DatabaseRequestType::Read, self.no_such_field(), false),
        }
    }

    /// A count of records by the value of a column, where a column can be counted by.
    fn count_by_group(&self) -> Option<Operation> {
        let (column, values) = self.examples.grouped_by()?;
        let [most, fewest] = values.map(|value| Sample::object([(column, value)]));
        let group = |values: Sample, count: u32| {
            Sample::object([("values", values), ("count", plain(count))])
        };
        let no_columns = "A grouped count requires a 'groupBy' array of 1 to 3 column names.";
        Some(Operation {
            name: "count-by-group",
            words: "pages.model.countByGroup",
            method: "POST",
            answers_get: false,
            route: "/count-by-group",
            page_query: "",
            takes: vec![in_the_body(vec![
                parameter("groupBy", "array", "pages.model.groupByDescription"),
                QUERY,
            ])],
            alternative: None,
            refusal_keys: Vec::new(),
            body: Some(Sample::object([
                ("query", self.examples.grouped_query()),
                ("groupBy", Sample::List(vec![plain(column)])),
            ])),
            answer: Sample::object([
                (
                    "groups",
                    Sample::List(vec![group(most, 12), group(fewest, 3)]),
                ),
                ("hasMore", plain(false)),
            ]),
            refusals: self.refusals(DatabaseRequestType::Read, no_columns.to_string(), false),
        })
    }

    /// Telemetry's sums over time.
    fn aggregate(&self) -> Option<Operation> {
        if !self.is_telemetry() {
            return None;
        }
        let (column, time) = self.examples.aggregated()?;
        let [from, to] = AGGREGATED_DAY;
        let bucket = |hour: &str, value: u32| {
            Sample::object([("timestamp", plain(hour)), ("value", plain(value))])
        };
        Some(Operation {
            name: "aggregate",
            words: "pages.model.aggregate",
            method: "POST",
            answers_get: false,
            route: "/aggregate",
            page_query: "",
            takes: vec![in_the_body(vec![parameter(
                "aggregateBy",
                "JSON",
                "pages.model.aggregateByDescription",
            )])],
            alternative: None,
            refusal_keys: Vec::new(),
            body: Some(Sample::object([(
                "aggregateBy",
                Sample::object([
                    ("aggregationType", plain("Count")),
                    ("aggregateColumnName", plain(column)),
                    ("aggregationTimestampColumnName", plain(time)),
                    ("startTimestamp", plain(from)),
                    ("endTimestamp", plain(to)),
                    ("query", Sample::Object(Vec::new())),
                    ("limit", plain(100)),
                    ("skip", plain(0)),
                ]),
            )])),
            answer: Sample::object([
                (
                    "data",
                    Sample::List(vec![
                        bucket(from, 42),
                        bucket("2026-01-15T01:00:00.000Z", 57),
                    ]),
                ),
                ("truncated", plain(false)),
            ]),
            refusals: self.refusals(
                DatabaseRequestType::Read,
                "aggregationType is required".to_string(),
                false,
            ),
        })
    }

    fn create(&self) -> Operation {
        let no_data = match self.resource.table {
            ResourceTable::Records(_) => {
                "Invalid request body. Expected { \"data\": { ...fields... } }."
            }
            ResourceTable::Telemetry(_) => "Invalid request body. Expected { \"data\": { ... } }.",
        };
        Operation {
            name: "create",
            words: "pages.model.create",
            method: "POST",
            answers_get: false,
            route: "",
            page_query: "",
            takes: vec![in_the_body(vec![parameter(
                "data",
                "JSON",
                "pages.model.createDataDescription",
            )])],
            alternative: None,
            refusal_keys: Vec::new(),
            body: Some(Sample::object([("data", self.examples.create())])),
            answer: self.examples.record(0),
            refusals: self.refusals(DatabaseRequestType::Create, no_data.to_string(), false),
        }
    }

    /// The route beside `PUT` or `DELETE`, which telemetry has none of.
    fn alternative(&self, words: &'static str, route: &'static str) -> Option<AlternativeRoute> {
        (!self.is_telemetry()).then_some(AlternativeRoute { words, route })
    }

    fn update(&self) -> Operation {
        Operation {
            name: "update",
            words: "pages.model.update",
            method: "PUT",
            answers_get: false,
            route: "/:id",
            page_query: "",
            takes: vec![
                in_the_address("pages.model.idDescription"),
                in_the_body(vec![parameter(
                    "data",
                    "JSON",
                    "pages.model.updateDataDescription",
                )]),
            ],
            alternative: self.alternative(
                "pages.model.alternativeMethodsBodyUpdate",
                "/:id/update-item",
            ),
            refusal_keys: Vec::new(),
            body: Some(Sample::object([("data", self.examples.update())])),
            answer: Sample::Object(Vec::new()),
            refusals: self.refusals(DatabaseRequestType::Update, no_id(), true),
        }
    }

    fn delete(&self) -> Operation {
        let mut refusals = self.refusals(DatabaseRequestType::Delete, no_id(), true);
        if self.is_telemetry() {
            // It has no row with an ID that is none, and says so.
            refusals.retain(|refusal| refusal.status != 400);
        }
        Operation {
            name: "delete",
            words: "pages.model.delete",
            method: "DELETE",
            answers_get: false,
            route: "/:id",
            page_query: "",
            takes: vec![in_the_address("pages.model.idDescription")],
            alternative: self.alternative(
                "pages.model.alternativeMethodsBodyDelete",
                "/:id/delete-item",
            ),
            refusal_keys: Vec::new(),
            body: None,
            answer: Sample::Object(Vec::new()),
            refusals,
        }
    }

    /// The move of a record in the list its project keeps in order.
    fn move_in_list(&self) -> Option<Operation> {
        let ResourceTable::Records(table) = self.resource.table else {
            return None;
        };
        let list = list_order_spec(table.table_name)?;
        // The record takes the place of the first of two, in a list numbered from the top or from
        // the bottom.
        let [id, place_of_id] = [0, 1].map(|index| self.examples.id(index));
        let (first, second) = if list.descending { (2, 1) } else { (1, 2) };
        let numbered = |id: &str, number: u32| {
            Sample::object([("_id", plain(id)), (list.column, plain(number))])
        };
        let keeps_states_in_order = table
            .list_order
            .is_some_and(|order| !order.keeps_in_order().is_empty());
        let mut refusal_keys = vec![
            "pages.modelEndpoints.moveInListPlaceRefused",
            "pages.modelEndpoints.moveInListRecordNotFound",
            "pages.modelEndpoints.moveInListNotAllowed",
        ];
        if keeps_states_in_order {
            refusal_keys.push("pages.modelEndpoints.moveInListBuiltInOrder");
        }
        let no_place = "Send placeOfId: the ID of the row whose place this row takes, as { \"placeOfId\": \"<id>\" }.";
        let mut refusals = vec![
            refused(400, no_place),
            refused_in_message(401, NOT_SIGNED_IN),
            refused(404, format!("{} not found.", table.singular_name)),
        ];
        if !is_api_excluded_permissions(table.update_permissions()) {
            let words = self.missing_permission(DatabaseRequestType::Update);
            refusals.push(refused(422, words));
        }
        Some(Operation {
            name: "move",
            words: "pages.modelEndpoints.moveInList",
            method: "POST",
            answers_get: false,
            route: "/:id/move",
            page_query: "",
            takes: vec![
                in_the_address("pages.modelEndpoints.moveInListIdDescription"),
                in_the_body(vec![parameter(
                    "placeOfId",
                    "text",
                    "pages.modelEndpoints.placeOfIdDescription",
                )]),
            ],
            alternative: None,
            refusal_keys,
            body: Some(Sample::object([("placeOfId", plain(place_of_id.as_str()))])),
            answer: Sample::object([(
                "changedRows",
                Sample::List(vec![numbered(&id, first), numbered(&place_of_id, second)]),
            )]),
            refusals,
        })
    }

    /// The routes only this resource has.
    fn of_this_resource_alone(&self) -> Vec<Operation> {
        match self.resource.table_name.as_str() {
            "OnCallDutyPolicySchedule" => vec![read_layers(), save_layers()],
            "OnCallDutyPolicyUserOverride" => vec![end_now(&self.examples.id(0))],
            _ => Vec::new(),
        }
    }
}

/// What a route that wants somebody signed in, or a key, tells anybody else.
const NOT_SIGNED_IN: &str = "Authentication required. Please sign in to access this resource.";

const SCHEDULE_NOT_FOUND: &str = "On-Call Schedule not found.";

/// The layers of the example's schedule, and the people in them.
const LAYERS: [&str; 2] = [
    "a1f0c3d2-5b4e-4c6a-9d8e-7f6a5b4c3d21",
    "b2e1d4c3-6c5f-4d7b-8e9f-0a1b2c3d4e32",
];
const LAYER_USERS: [&str; 2] = [
    "c3d2e5f4-7d6a-4e8c-9fa0-1b2c3d4e5f43",
    "d4e3f6a5-8e7b-4f9d-a0b1-2c3d4e5f6a54",
];
const USERS: [&str; 3] = [
    "e5f4a7b6-9f8c-4a0e-b1c2-3d4e5f6a7b65",
    "f6a5b8c7-a09d-4b1f-c2d3-4e5f6a7b8c76",
    "0a1b2c3d-4e5f-4a6b-9c7d-8e9f0a1b2c87",
];
const LAYERS_VERSION: &str = "1-2-2-1x2c9qkd8f3-k3s8d01mv2a";

/// The layers of a schedule as a save sends them and a read answers them.
fn layers(kept: &[(&str, &[usize])], added: Option<&str>, deleted: &[&str]) -> Sample {
    let layer = |(id, people): &(&str, &[usize])| {
        let people = people.iter().filter_map(|person| {
            Some(Sample::object([
                ("layerUserId", plain(*LAYER_USERS.get(*person)?)),
                ("userId", plain(*USERS.get(*person)?)),
            ]))
        });
        let added = added.map(|user| Sample::object([("userId", plain(user))]));
        Sample::object([
            ("layerId", plain(*id)),
            ("users", Sample::List(people.chain(added).collect())),
        ])
    };
    Sample::object([
        ("basedOnVersion", plain(LAYERS_VERSION)),
        ("layers", Sample::List(kept.iter().map(layer).collect())),
        (
            "deletedLayerIds",
            Sample::List(deleted.iter().map(|id| plain(*id)).collect()),
        ),
    ])
}

/// A schedule's layers, as a save that changes nothing would send them.
fn read_layers() -> Operation {
    let [first, second] = LAYERS;
    Operation {
        name: "read-layers",
        words: "pages.modelEndpoints.scheduleLayersRead",
        method: "GET",
        answers_get: false,
        route: "/:id/layers",
        page_query: "",
        takes: vec![in_the_address("pages.modelEndpoints.scheduleIdDescription")],
        alternative: None,
        refusal_keys: Vec::new(),
        body: None,
        answer: layers(&[(first, &[0, 1]), (second, &[])], None, &[]),
        refusals: vec![
            refused_in_message(400, &no_id()),
            refused_in_message(401, NOT_SIGNED_IN),
            refused_in_message(404, SCHEDULE_NOT_FOUND),
        ],
    }
}

/// A save of the same layers: the two people of the first swap turns, somebody is added after
/// them, and the second layer is deleted.
fn save_layers() -> Operation {
    let [first, second] = LAYERS;
    let [.., added] = USERS;
    let changed_since = "Someone else changed the layers of this schedule after you opened it, so your changes were not saved. Reload to see their changes, then make yours again.";
    let no_version = "Send basedOnVersion: the version of the layers your changes were made to. Read the layers again and send the version they are at.";
    Operation {
        name: "save-layers",
        words: "pages.modelEndpoints.scheduleLayersSave",
        method: "POST",
        answers_get: false,
        route: "/:id/save-layers",
        page_query: "",
        takes: vec![
            in_the_address("pages.modelEndpoints.scheduleIdDescription"),
            in_the_body(vec![
                parameter(
                    "basedOnVersion",
                    "text",
                    "pages.modelEndpoints.basedOnVersionDescription",
                ),
                parameter("layers", "array", "pages.modelEndpoints.layersDescription"),
                parameter(
                    "deletedLayerIds",
                    "array",
                    "pages.modelEndpoints.deletedLayerIdsDescription",
                ),
            ]),
        ],
        alternative: None,
        refusal_keys: vec![
            "pages.modelEndpoints.scheduleLayersConflict",
            "pages.modelEndpoints.scheduleLayersBadRequest",
        ],
        body: Some(layers(&[(first, &[1, 0])], Some(added), &[second])),
        answer: Sample::object([
            ("version", plain("1-1-3-0m4k2c8x1qz-9a1d7e3k5p")),
            ("deletedLayers", plain(1)),
            ("movedLayers", plain(0)),
            ("addedLayerUsers", plain(1)),
            ("removedLayerUsers", plain(0)),
            ("movedLayerUsers", plain(2)),
        ]),
        refusals: vec![
            refused_in_message(400, no_version),
            refused_in_message(401, NOT_SIGNED_IN),
            refused_in_message(404, SCHEDULE_NOT_FOUND),
            refused_in_message(409, changed_since),
        ],
    }
}

/// The end of an override that is under way.
fn end_now(id: &str) -> Operation {
    Operation {
        name: "end-now",
        words: "pages.modelEndpoints.userOverrideEndNow",
        method: "POST",
        answers_get: false,
        route: "/:id/end-now",
        page_query: "",
        takes: vec![in_the_address("pages.modelEndpoints.userOverrideIdDescription")],
        alternative: None,
        refusal_keys: vec!["pages.modelEndpoints.userOverrideEndNowRefused"],
        body: None,
        answer: json!({ "_id": id, "endsAt": "2026-01-15T12:00:00.000Z" }).into(),
        refusals: vec![
            refused_in_message(
                400,
                "This override has already ended, so it can't be changed. Add a new override instead.",
            ),
            refused_in_message(401, NOT_SIGNED_IN),
            refused_in_message(
                404,
                "This user override was not found. It may have been deleted: read the overrides again.",
            ),
        ],
    }
}
