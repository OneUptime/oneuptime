//! What `oneuptime_describe_resource` answers (Node's `Tools/DescribeResource.ts`): each field of
//! one kind of record or of telemetry, what it means, and how to filter, sort and select by it.
//! The tools' own schemas say little of it, so that a client can load the whole list of them.

use crate::always_ask::describe_writes_that_ask_a_person;
use crate::catalog::{
    takes_owners_on_create, OWNER_TEAMS_ON_CREATE_KEY, OWNER_USERS_ON_CREATE_KEY,
};
use crate::helper_tools::{Model, Resource};
use crate::record_tools::{column_access, is_large, naming_fields, relation_access, Access};
use ou_db_pg::is_sorted_by_through_a_relation;
use ou_schema_ir::{
    find_pg_table, ChTableDescriptor, PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor,
    QueryOperatorFamily,
};
use serde_json::{json, Map, Value};

const NUMBER_OR_TIME: &str = "<number or ISO-8601 time>";
const MAP: &str = "Map(String, String)";

/// The fields people search first, where a resource has one.
const SEARCHED_FIRST: [&str; 3] = ["title", "name", "body"];

/// How an operator is written in a `query`: the shapes are not all alike.
fn written(operator: &str) -> Value {
    match operator {
        "IsNull" | "NotNull" => json!({ "_type": operator }),
        "InBetween" => {
            json!({ "_type": operator, "startValue": NUMBER_OR_TIME, "endValue": NUMBER_OR_TIME })
        }
        "GreaterThan" | "GreaterThanOrEqual" | "LessThan" | "LessThanOrEqual" => {
            json!({ "_type": operator, "value": NUMBER_OR_TIME })
        }
        "Search" => json!({ "_type": operator, "value": "<part of the text>" }),
        "Includes" => json!({ "_type": operator, "value": ["<any of these values>"] }),
        _ => json!({ "_type": operator, "value": "<value>" }),
    }
}

/// Every operator the fields of records take, in the order they are told
/// (`ModelSchema.getValidOperatorsForColumnType`).
const OPERATORS_OF_RECORDS: [&str; 12] = [
    "EqualTo",
    "NotEqual",
    "IsNull",
    "NotNull",
    "EqualToOrNull",
    "Search",
    "Includes",
    "GreaterThan",
    "LessThan",
    "GreaterThanOrEqual",
    "LessThanOrEqual",
    "InBetween",
];

/// The operators a field of a record of this family takes.
fn record_operators(family: QueryOperatorFamily) -> Vec<&'static str> {
    let taken = family.operators();
    let mut operators = OPERATORS_OF_RECORDS.to_vec();
    operators.retain(|operator| taken.contains(operator));
    operators
}

/// The operators a field of telemetry of this type takes
/// (`AnalyticsModelSchema.getValidOperatorsForColumnType`).
fn telemetry_operators(kind: &str) -> &'static [&'static str] {
    match kind {
        "Object ID" => &["EqualTo", "NotEqual", "IsNull", "NotNull", "Includes"],
        "Text" => &[
            "EqualTo",
            "NotEqual",
            "IsNull",
            "NotNull",
            "Includes",
            "EqualToOrNull",
            "Search",
        ],
        "Array of Text" => &[
            "EqualTo", "NotEqual", "IsNull", "NotNull", "Includes", "Search",
        ],
        "Boolean" => &["EqualTo", "NotEqual", "IsNull", "NotNull"],
        MAP => &["EqualTo", "NotEqual", "IsNull", "NotNull", "Search"],
        "JSON"
        | "JSON Array"
        | "Array of Numbers"
        | "Array of Big Numbers"
        | "Array of Decimals" => &["IsNull", "NotNull"],
        _ => &[
            "EqualTo",
            "NotEqual",
            "IsNull",
            "NotNull",
            "GreaterThan",
            "GreaterThanOrEqual",
            "LessThan",
            "LessThanOrEqual",
            "InBetween",
        ],
    }
}

/// A resource's fields as they are told, and what is said of them together.
#[derive(Debug, Default)]
struct Fields {
    told: Map<String, Value>,
    operators_by_type: Map<String, Value>,
    /// Those whose text a filter searches, in the model's order.
    searched: Vec<&'static str>,
    /// The first that is filtered by its keys: one of pairs, and one of JSON.
    map: Option<&'static str>,
    json: Option<&'static str>,
    /// Whether a related record comes back with what it is called.
    names_related_records: bool,
}

/// What a field of this type is told with.
fn field_of(kind: &str, description: Option<&str>) -> Value {
    let mut field = json!({ "type": kind });
    if let Some(words) = description.filter(|words| !words.is_empty()) {
        field["description"] = json!(words);
    }
    field
}

impl Fields {
    fn of_records(table: &PgTableDescriptor) -> Self {
        let mut fields = Self::default();
        for name in table.field_order() {
            let mut relations = table.relations().iter();
            if let Some(column) = table.find_column(name) {
                fields.add_column(table, column);
            } else if let Some(relation) = relations.find(|each| each.property_name == *name) {
                fields.add_relation(table, relation);
            }
        }
        fields
    }

    fn of_telemetry(table: &'static ChTableDescriptor) -> Self {
        let mut fields = Self::default();
        let columns = table.column_order().iter();
        for column in columns.filter_map(|key| table.find_column(key)) {
            // Every reader of the table may name a row's ID and the time it came in.
            let is_always_read = matches!(column.key, "_id" | "createdAt");
            if !is_always_read && column.read_permissions().is_empty() {
                continue;
            }
            let kind = column.column_type;
            let mut field = field_of(kind, column.description);
            field["filter"] = json!(true);
            fields.filtered(column.key, kind, telemetry_operators(kind));
            if column.is_sortable() {
                field["sort"] = json!(true);
            }
            if kind == MAP {
                fields.map.get_or_insert(column.key);
            }
            fields.told.insert(column.key.to_string(), field);
        }
        fields
    }

    fn filtered(&mut self, name: &'static str, kind: &str, operators: &[&str]) {
        if operators.contains(&"Search") {
            self.searched.push(name);
        }
        self.operators_by_type
            .insert(kind.to_string(), json!(operators));
    }

    fn add_column(&mut self, table: &PgTableDescriptor, column: &PgColumnDescriptor) {
        let access = column_access(table, column);
        if access == Access::None {
            return;
        }
        let kind = column.column_type.unwrap_or("Text");
        let mut field = field_of(kind, column.description);
        if access == Access::OnlyWritten {
            field["writeOnly"] = json!(true);
        } else {
            if !column.hide_column_in_documentation && column.name != "version" {
                field["filter"] = json!(true);
                let family = QueryOperatorFamily::for_column_type(column.column_type);
                self.filtered(column.name, kind, &record_operators(family));
                if column.is_sortable() {
                    field["sort"] = json!(true);
                }
                if kind == "JSON" {
                    self.json.get_or_insert(column.name);
                }
            }
            if is_large(table, column) {
                field["large"] = json!(true);
            }
            if column.is_kept_secret() {
                field["secret"] = json!(true);
            }
        }
        self.told.insert(column.name.to_string(), field);
    }

    fn add_relation(&mut self, table: &PgTableDescriptor, relation: &PgRelationDescriptor) {
        let access = relation_access(table, relation);
        if access == Access::None {
            return;
        }
        let name = relation.property_name;
        let is_list = relation.relation_type == "many-to-many";
        let kind = if is_list { "Entity Array" } else { "Entity" };
        let mut field = field_of(kind, relation.description);
        if access == Access::OnlyWritten {
            field["writeOnly"] = json!(true);
        } else if is_list {
            field["filter"] = json!(true);
            self.filtered(
                name,
                kind,
                &record_operators(QueryOperatorFamily::EntityArray),
            );
        } else {
            // The documentation hides a relation with the column that holds its ID.
            let id = relation.join_column.and_then(|id| table.find_column(id));
            let is_hidden = id.is_some_and(|id| id.hide_column_in_documentation);
            let sort_by = fields_it_sorts_by(relation);
            if !is_hidden && !sort_by.is_empty() {
                field["sort"] = json!(true);
                field["sortBy"] = json!(sort_by);
            }
        }
        if let Some(names) = naming_fields(table, relation) {
            field["comesBackWith"] = json!(names);
            self.names_related_records = true;
        }
        self.told.insert(name.to_string(), field);
    }
}

/// The fields of its record a sort through `relation` may name.
fn fields_it_sorts_by(relation: &PgRelationDescriptor) -> Vec<&'static str> {
    let Some(related) = find_pg_table(relation.target_table) else {
        return Vec::new();
    };
    let columns = related.field_order().iter();
    columns
        .filter_map(|name| related.find_column(name))
        .filter(|column| is_sorted_by_through_a_relation(related, column))
        .map(|column| column.name)
        .collect()
}

/// What an agent is told of `resource` (`buildDescription`).
pub(crate) fn description_of(resource: &Resource<'_>) -> Value {
    let (fields, time_field) = match resource.model {
        Model::Record(table) => (Fields::of_records(table), "createdAt"),
        Model::Telemetry(table) => (Fields::of_telemetry(table), table.default_sort_column),
    };
    let tools = resource.tools();
    let mut operators = Map::new();
    for operator in fields
        .operators_by_type
        .values()
        .filter_map(Value::as_array)
        .flatten()
    {
        if let Some(operator) = operator.as_str() {
            operators
                .entry(operator)
                .or_insert_with(|| written(operator));
        }
    }
    json!({
        "success": true,
        "resource": resource.singular(),
        "usage": usage(resource, &tools, &fields, time_field),
        "example": example(&tools, &fields, time_field),
        "operators": operators,
        "operatorsByType": fields.operators_by_type,
        "fields": fields.told,
        "tools": tools,
    })
}

/// A filter, a sort and a limit the resource takes, to adapt (`buildExample`).
fn example(tools: &Map<String, Value>, fields: &Fields, time_field: &str) -> Value {
    let mut query = Map::new();
    let first = SEARCHED_FIRST
        .iter()
        .find(|name| fields.searched.contains(name));
    if let Some(name) = first.or_else(|| fields.searched.first()) {
        query.insert((*name).to_string(), written("Search"));
    }
    query.insert(time_field.to_string(), written("GreaterThan"));
    json!({
        "tool": tools.get("list"),
        "arguments": { "query": query, "sort": { time_field: "DESC" }, "limit": 10 },
    })
}

/// How `query`, `sort` and `select` are written, and what else its tools take (`buildUsage`).
fn usage(
    resource: &Resource<'_>,
    tools: &Map<String, Value>,
    fields: &Fields,
    time_field: &str,
) -> Value {
    let mut usage = json!({
        "query": "Pass {\"<field>\": <value or operator>}. A plain value matches exactly, and every field given must match. Use fields marked filter, with the operators of their type.",
    });
    if let Some(field) = fields.map {
        usage["maps"] = json!(format!("A {MAP} field is filtered by its keys: {{\"{field}\": {{\"<key>\": <value or operator>}}}}."));
    }
    let Model::Record(table) = resource.model else {
        usage["sort"] = json!("Pass {\"<field>\": \"ASC\" or \"DESC\"}. Use fields marked sort.");
        usage["select"] = json!("Pass an array of field names. Omit it for all readable fields. Select only what you need: telemetry rows can be large.");
        usage["time"] = json!(format!(
            "Telemetry tables are large: always filter on {time_field}."
        ));
        return usage;
    };
    usage["sort"] = json!("Pass {\"<field>\": \"ASC\" or \"DESC\"}, or {\"<field>\": {\"direction\": \"DESC\", \"nulls\": \"LAST\"}} to say where records with no value go (FIRST or LAST). A relation marked sort sorts by one of the fields its sortBy names: {\"<relation>\": {\"<field>\": \"ASC\"}}. Use fields marked sort.");
    let select = "Pass an array of field names. Omit it for all readable fields, except those marked large or secret, which come back only when selected.";
    usage["select"] = match fields.names_related_records {
        true => json!(format!("{select} A relation marked comesBackWith comes back with those fields of its record beside its ID, such as its name, whenever it or the field holding its ID is selected.")),
        false => json!(select),
    };
    if let Some(field) = fields.json {
        usage["json"] = json!(format!("A JSON field is filtered by its keys: {{\"{field}\": {{\"<key>\": <value or operator>}}}}. IsNull and NotNull on the field itself ask whether it holds anything."));
    }
    if takes_owners_on_create(table.table_name) {
        usage["owners"] = json!(format!("The create tool takes {OWNER_USERS_ON_CREATE_KEY} and {OWNER_TEAMS_ON_CREATE_KEY} beside the fields: the IDs of the users and teams who own it from the start, who are told it was created. A caller who may not add them is refused before anything is saved. Owners added later may miss the created notification."));
    }
    if let Some(asks) = describe_writes_that_ask_a_person(table.table_name) {
        usage["asksAPerson"] = json!(asks);
    }
    if let (Some(column), Some(tool)) = (
        resource.list_column(),
        tools.get("move").and_then(Value::as_str),
    ) {
        usage["order"] = json!(format!("Its rows are a list in order by {column}, top first. Writing {column} places only that row, even beside a row at the same number. To move a row past others, as dragging it in the dashboard does, call {tool} with resource \"{}\", the row's id and placeOfId.", resource.singular()));
    }
    usage
}
