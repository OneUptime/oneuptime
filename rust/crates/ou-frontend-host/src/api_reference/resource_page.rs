//! What the page of a resource shows (`views/resource.html`): its fields, its operations, each
//! with a request in every client's words and what the server answers it, and who may do what.

use super::catalog::{is_master_admin_api_table, ReferenceCatalog, ReferenceResource};
use super::data_types;
use super::guides::permission_description;
use super::request_examples::{ExampleRequest, RequestExamples, Sample};
use super::resource_endpoints::{Operation, Operations, ParameterList};
use super::resource_fields::ReferenceField;
use ou_db_pg::DatabaseRequestType;
use ou_schema_ir::{find_ch_table, find_pg_table, permission_display_title};
use serde::Serialize;

/// How many fields a long list shows before it folds the rest.
const FIELDS_SHOWN_FIRST: usize = 10;

/// The fewest fields worth a fold: the list is shown whole with fewer after its first ones.
const FEWEST_FOLDED: usize = 5;

/// What the permissions stand for that nobody is given: who holds them.
const HELD_BY_ITSELF: [(&str, &str); 3] = [
    ("Public", "Anybody, signed in or not."),
    (
        "CurrentUser",
        "Anybody who is signed in, for what is their own.",
    ),
    ("AuthenticatedRequest", "Any request of somebody signed in."),
];

/// A field, as a row of the list.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FieldRow {
    name: &'static str,
    /// Its type, or what the records are that it names.
    kind: &'static str,
    /// Whether it names more than one record.
    is_list: bool,
    /// The page that describes the type or those records.
    kind_page: Option<String>,
    is_required: bool,
    is_read_only: bool,
    default: Option<String>,
    description: &'static str,
    create: Vec<&'static str>,
    read: Vec<&'static str>,
    update: Vec<&'static str>,
}

/// How many fields each filter of the list shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FieldCounts {
    all: usize,
    required: usize,
    writable: usize,
    read_only: usize,
}

/// One answer of an operation, behind its button.
#[derive(Debug, Serialize)]
struct AnswerTab {
    code: u16,
    label: String,
    tone: &'static str,
    json: String,
}

/// An operation, as its section shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OperationView {
    /// The section's id.
    id: String,
    /// What the keys of its words begin with.
    words: &'static str,
    /// The resource's name in the sentence that says what it does: of one record, or of many.
    names: String,
    /// The methods it answers, and the one the examples use.
    methods: Vec<&'static str>,
    method: &'static str,
    path: String,
    /// The path with what the example's address asks for.
    request_url: String,
    takes: Vec<ParameterList>,
    is_aggregate: bool,
    alternative_words: Option<&'static str>,
    alternative_path: Option<String>,
    refusal_keys: Vec<&'static str>,
    code_examples: RequestExamples,
    answers: Vec<AnswerTab>,
}

/// A permission, as a card lists it.
#[derive(Debug, Serialize)]
struct PermissionRow {
    permission: &'static str,
    title: &'static str,
    description: &'static str,
}

/// Who may do one thing with the resource.
#[derive(Debug, Serialize)]
struct PermissionCard {
    /// `read`, `create`, `update` or `delete`, as the keys of its words name it.
    operation: &'static str,
    permissions: Vec<PermissionRow>,
}

/// Everything a resource's page shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ResourcePage {
    title: String,
    plural: String,
    description: String,
    api_path: String,
    counts: FieldCounts,
    /// The fields in the order a reader needs them, the first of a long list and the rest.
    fields: Vec<FieldRow>,
    folded_fields: Vec<FieldRow>,
    /// The fields a count can be grouped by.
    grouped_by: String,
    operations: Vec<OperationView>,
    /// None of a master admin's: its page says who may call it.
    permissions: Option<Vec<PermissionCard>>,
}

/// The records a relation to `table` names: one of them as the page calls it, and the page,
/// where this server has one.
fn related(catalog: &ReferenceCatalog, table: &'static str) -> (&'static str, Option<String>) {
    let resource = catalog.resource_of(table);
    let name = find_pg_table(table)
        .map(|table| table.singular_name)
        .or_else(|| find_ch_table(table).map(|table| table.singular_name));
    (
        name.filter(|name| !name.is_empty()).unwrap_or(table),
        resource.map(|resource| resource.path.clone()),
    )
}

fn field_row(catalog: &ReferenceCatalog, field: ReferenceField) -> FieldRow {
    let (kind, kind_page) = match field.related_table {
        Some(table) => related(catalog, table),
        None => (
            field.kind,
            data_types::path_of(field.kind).map(str::to_string),
        ),
    };
    FieldRow {
        name: field.name,
        kind,
        is_list: field.kind == "Entity Array",
        kind_page,
        is_required: field.is_required,
        is_read_only: field.is_read_only,
        default: field.default,
        description: field.description,
        create: field.create,
        read: field.read,
        update: field.update,
    }
}

fn answer(status: u16, body: &Sample) -> AnswerTab {
    let (label, tone) = match status {
        200 => ("200 OK".to_string(), "success"),
        400 => ("400".to_string(), "warn"),
        _ => (status.to_string(), "danger"),
    };
    AnswerTab {
        code: status,
        label,
        tone,
        json: body.to_json(4),
    }
}

/// `operation` of `resource`, asked of the server at `origin` for the record `id`.
fn operation_view(
    operation: Operation,
    resource: &ReferenceResource,
    id: &str,
    origin: &str,
) -> OperationView {
    let path_of = |route: &str| format!("/api{}{route}", resource.crud_api_path);
    let path = path_of(operation.route);
    let is_of_many = matches!(
        operation.name,
        "list" | "count" | "count-by-group" | "aggregate"
    );
    let names = if is_of_many {
        &resource.plural_name
    } else {
        &resource.name
    };
    let request = ExampleRequest {
        method: operation.method,
        url: format!("{origin}{}", operation.address(resource, id)),
        body: operation.body,
    };
    let refusals = operation.refusals.iter();
    let refusals = refusals.map(|refusal| answer(refusal.status, &refusal.body));
    let is_get_too = operation.answers_get.then_some("GET");
    OperationView {
        id: match operation.name {
            "list" => format!("list-all-{}", resource.path),
            name => name.to_string(),
        },
        words: operation.words,
        names: names.clone(),
        methods: is_get_too.into_iter().chain([operation.method]).collect(),
        method: operation.method,
        request_url: format!("{path}{}", operation.page_query),
        path,
        takes: operation.takes,
        is_aggregate: operation.name == "aggregate",
        alternative_words: operation.alternative.as_ref().map(|one| one.words),
        alternative_path: operation.alternative.map(|one| path_of(one.route)),
        refusal_keys: operation.refusal_keys,
        code_examples: RequestExamples::of(&request),
        answers: std::iter::once(answer(200, &operation.answer))
            .chain(refusals)
            .collect(),
    }
}

fn permission_row(permission: &'static str) -> PermissionRow {
    let held_by_itself = HELD_BY_ITSELF.iter().find(|(name, _)| *name == permission);
    let description = held_by_itself.map(|(_, description)| *description);
    PermissionRow {
        permission,
        title: permission_display_title(permission),
        description: description
            .or_else(|| permission_description(permission))
            .unwrap_or_default(),
    }
}

impl ResourcePage {
    /// The page of `resource` on the server at `origin`.
    pub(super) fn new(
        catalog: &ReferenceCatalog,
        resource: &ReferenceResource,
        origin: &str,
    ) -> Self {
        let fields = resource.fields();
        let operations = Operations::new(resource, &fields);
        let id = operations.examples.id(0);
        let grouped_by = operations.examples.count_by_group_columns();
        let grouped_by: Vec<&str> = grouped_by.iter().map(|field| field.name).collect();
        let views = operations.all().into_iter();
        let views = views.map(|operation| operation_view(operation, resource, &id, origin));
        let cards = [
            ("read", DatabaseRequestType::Read),
            ("create", DatabaseRequestType::Create),
            ("update", DatabaseRequestType::Update),
            ("delete", DatabaseRequestType::Delete),
        ];
        let cards = cards.map(|(name, operation)| PermissionCard {
            operation: name,
            permissions: resource
                .permissions(operation, &fields)
                .iter()
                .map(|permission| permission_row(permission))
                .collect(),
        });
        let count = |is_counted: fn(&ReferenceField) -> bool| {
            fields.iter().filter(|field| is_counted(field)).count()
        };
        let counts = FieldCounts {
            all: fields.len(),
            required: count(|field| field.is_required),
            writable: count(|field| !field.is_read_only),
            read_only: count(|field| field.is_read_only),
        };
        let page = Self {
            title: resource.name.clone(),
            plural: resource.plural_name.clone(),
            description: resource.description.clone(),
            api_path: format!("/api{}", resource.crud_api_path),
            counts,
            fields: Vec::new(),
            folded_fields: Vec::new(),
            grouped_by: grouped_by.join(", "),
            operations: views.collect(),
            permissions: (!is_master_admin_api_table(&resource.table_name))
                .then(|| cards.into_iter().collect()),
        };
        page.with_fields(catalog, fields)
    }

    /// The same page with its `fields`: what a create has to send, then what can be set, then
    /// what only OneUptime writes.
    fn with_fields(mut self, catalog: &ReferenceCatalog, mut fields: Vec<ReferenceField>) -> Self {
        fields.sort_by_key(|field| match field {
            field if field.is_required => 0,
            field if field.is_read_only => 2,
            _ => 1,
        });
        let is_folded = fields.len() >= FIELDS_SHOWN_FIRST + FEWEST_FOLDED;
        let shown = if is_folded {
            FIELDS_SHOWN_FIRST
        } else {
            fields.len()
        };
        let mut rows = fields.into_iter().map(|field| field_row(catalog, field));
        self.fields = rows.by_ref().take(shown).collect();
        self.folded_fields = rows.collect();
        self
    }
}
