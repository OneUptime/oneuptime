//! `AffectedResourceSearchAPI`: the picker of affected resources, where somebody says what an
//! incident or an alert is about, or what a maintenance event is for (#14084).
//!
//! It offers, of each kind, what the person may read. Each kind is read through the record
//! service with their permissions, as the kind's own list is: a permission limited to labels or
//! to what its team owns, and a block with labels, hold here as they hold there (#18865).

use super::*;
use futures::future::try_join;
use futures::stream::{self, StreamExt};
use ou_db_pg::find_column;
use ou_schema_ir::PgTableDescriptor;

/// How many resources of a kind are listed when the request does not say
/// (`AFFECTED_RESOURCE_SEARCH_DEFAULT_LIMIT`).
const DEFAULT_LIMIT: u32 = 15;
/// How many of a kind are listed at most (`AFFECTED_RESOURCE_SEARCH_MAX_LIMIT`).
const MAX_LIMIT: u32 = 50;
/// How many characters of the typed text are looked for
/// (`AFFECTED_RESOURCE_SEARCH_MAX_TEXT_LENGTH`).
const MAX_TEXT_LENGTH: usize = 200;
/// How many of its words are looked for. Each is one more look at every column searched.
const MAX_WORDS: usize = 10;
/// How many kinds one search reads at the same time, each with two statements.
const KINDS_READ_AT_ONCE: usize = 6;

/// A kind of resource the picker offers (`AFFECTED_RESOURCE_KIND_SEARCH_SPECS`).
#[derive(Debug)]
struct ResourceKind {
    /// Its name in the request and in the answer, which is its table's too.
    name: &'static str,
    /// The columns each word of a typed text is looked for in.
    search_fields: &'static [&'static str],
    /// The column told beside a resource's name when it says something else.
    detail_field: Option<&'static str>,
}

/// A kind whose resources are found by their name and description.
const fn by_name_and_description(name: &'static str) -> ResourceKind {
    ResourceKind {
        name,
        search_fields: &["name", "description"],
        detail_field: None,
    }
}

/// The kinds, in the order a refusal names them (`AFFECTED_RESOURCE_KINDS`).
const RESOURCE_KINDS: &[ResourceKind] = &[
    by_name_and_description("Monitor"),
    ResourceKind {
        name: "Host",
        search_fields: &["name", "hostIdentifier", "hostIpAddresses", "description"],
        detail_field: None,
    },
    ResourceKind {
        name: "NetworkDevice",
        search_fields: &["name", "hostname", "dnsName", "description"],
        detail_field: Some("hostname"),
    },
    by_name_and_description("KubernetesCluster"),
    by_name_and_description("DockerHost"),
    by_name_and_description("PodmanHost"),
    by_name_and_description("ProxmoxCluster"),
    by_name_and_description("OpenStackCloud"),
    by_name_and_description("VMwareVCenter"),
    by_name_and_description("XcpNgPool"),
    by_name_and_description("CephCluster"),
    by_name_and_description("StorageArray"),
    by_name_and_description("DockerSwarmCluster"),
    by_name_and_description("IoTFleet"),
    by_name_and_description("DatabaseServer"),
    by_name_and_description("CloudResource"),
    by_name_and_description("NetworkSite"),
    by_name_and_description("Service"),
];

/// The kinds the list `field_name` names, each once.
fn parse_kinds(
    value: Option<&Value>,
    field_name: &str,
) -> Result<Vec<&'static ResourceKind>, DomainError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(DomainError::BadData(format!(
            "{field_name} must be a list of resource kinds."
        )));
    };
    let mut kinds: Vec<&'static ResourceKind> = Vec::new();
    for item in items {
        let known = item
            .as_str()
            .and_then(|name| RESOURCE_KINDS.iter().find(|kind| kind.name == name));
        let Some(kind) = known else {
            let preview: String = item.to_string().chars().take(60).collect();
            let names: Vec<&str> = RESOURCE_KINDS.iter().map(|kind| kind.name).collect();
            return Err(DomainError::BadData(format!(
                "{field_name} lists {preview}, which is not a kind of resource. Use one of: {}.",
                names.join(", ")
            )));
        };
        if !kinds.iter().any(|named| named.name == kind.name) {
            kinds.push(kind);
        }
    }
    Ok(kinds)
}

/// How many resources of a kind the request lists.
fn parse_limit(value: Option<&Value>) -> Result<u32, DomainError> {
    let asked = match value {
        None | Some(Value::Null) => return Ok(DEFAULT_LIMIT),
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        Some(_) => None,
    };
    let asked = asked
        .filter(|limit| limit.is_finite())
        .ok_or_else(|| DomainError::BadData("limitPerKind must be a number.".to_string()))?;
    Ok(asked.floor().clamp(1.0, f64::from(MAX_LIMIT)) as u32)
}

/// What a search asks (`AffectedResourceSearchRequest`).
struct SearchRequest {
    /// The text typed; empty when nothing was.
    text: String,
    /// The kinds to list.
    kinds: Vec<&'static ResourceKind>,
    /// The kinds to count only: none of them is listed.
    count_kinds: Vec<&'static ResourceKind>,
    /// How many resources of a kind to list.
    limit_per_kind: u32,
}

impl SearchRequest {
    fn parse(body: &Map<String, Value>) -> Result<Self, DomainError> {
        let text = match body.get("search") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(typed)) => {
                let cut: String = typed.trim().chars().take(MAX_TEXT_LENGTH).collect();
                cut.trim().to_string()
            }
            Some(_) => {
                return Err(DomainError::BadData("search must be text.".to_string()));
            }
        };
        let kinds = parse_kinds(body.get("kinds"), "kinds")?;
        if kinds.is_empty() {
            return Err(DomainError::BadData(
                "kinds must name at least one kind of resource to search.".to_string(),
            ));
        }
        let mut count_kinds = parse_kinds(body.get("countKinds"), "countKinds")?;
        count_kinds.retain(|counted| !kinds.iter().any(|listed| listed.name == counted.name));
        Ok(Self {
            text,
            kinds,
            count_kinds,
            limit_per_kind: parse_limit(body.get("limitPerKind"))?,
        })
    }
}

/// What reading one kind came to (`KindRead`).
enum KindRead {
    /// How many resources match, and the first of them.
    Found { count: u64, matches: Vec<Value> },
    /// The person may not read the kind: not its table, or not on the project's plan.
    Unreadable,
}

/// One search, reading each kind as the person who makes it may read it.
struct ResourceSearch<'a> {
    service: &'a PgService,
    props: &'a InteractionProps,
    project_id: &'a str,
    /// The text typed; empty when nothing was.
    text: &'a str,
}

impl ResourceSearch<'_> {
    /// How many resources of `kind` match the text, and the first `limit` of them; with a limit
    /// of 0 they are only counted.
    async fn read_kind(&self, kind: &ResourceKind, limit: u32) -> Result<KindRead, DbError> {
        match self.read_permitted(kind, limit).await {
            Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => {
                Ok(KindRead::Unreadable)
            }
            read => read,
        }
    }

    async fn read_permitted(&self, kind: &ResourceKind, limit: u32) -> Result<KindRead, DbError> {
        let table = find_table(kind.name)
            .ok_or_else(|| DbError::Database(format!("The schema has no {}.", kind.name)))?;
        // A match in a column the person may not read would tell them what it holds.
        let fields: Map<String, Value> = kind
            .search_fields
            .iter()
            .map(|field| ((*field).to_string(), json!(true)))
            .collect();
        let rbac = self.service.rbac();
        let fields = rbac.without_unreadable_columns(table, &fields, self.props);
        if !fields.contains_key("name") {
            return Ok(KindRead::Unreadable);
        }

        let mut query = Map::from_iter([("projectId".to_string(), json!(self.project_id))]);
        if find_column(table, "isArchived").is_some() {
            query.insert("isArchived".to_string(), json!(false));
        }
        let mut matching = query.clone();
        let searched: Vec<&String> = fields.keys().collect();
        for (at, word) in search_words(self.text).into_iter().enumerate() {
            let search = json!({ "_type": "MultiSearch", "fields": searched, "value": word });
            matching.insert(format!("_multiFieldSearch{at}"), search);
        }
        let count = self
            .service
            .count_by(table, matching.clone(), None, self.props, false);
        if limit == 0 {
            let count = count.await?.count;
            let matches = Vec::new();
            return Ok(KindRead::Found { count, matches });
        }

        let detail_field = kind
            .detail_field
            .filter(|field| fields.contains_key(*field));
        let page = self.read_page(table, matching, detail_field, limit);
        let (mut rows, count) = try_join(page, count).await?;
        // A page holds the first by name. When more match than it holds, a resource that is
        // called what was typed can be past its end: those whose name starts with the text are
        // read on their own then, and lead the page.
        let listed = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        if !self.text.is_empty() && !rows.is_empty() && count.count > listed {
            let named = json!({ "_type": "StartsWith", "value": self.text });
            query.insert("name".to_string(), named);
            let named = self.read_page(table, query, detail_field, limit).await?;
            rows = one_page(named, rows, limit);
        }

        let typed = self.text.to_lowercase();
        rows.sort_by_key(|row| rank(name_of(row), &typed));
        let matches: Vec<Value> = rows
            .iter()
            .filter_map(|row| as_match(row, detail_field))
            .collect();
        let count = count
            .count
            .max(u64::try_from(matches.len()).unwrap_or(u64::MAX));
        Ok(KindRead::Found { count, matches })
    }

    /// The first `limit` resources that `query` matches, by name.
    async fn read_page(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        detail_field: Option<&str>,
        limit: u32,
    ) -> Result<Vec<PgRow>, DbError> {
        let columns = ["_id", "name"].into_iter().chain(detail_field);
        let select: Map<String, Value> = columns
            .map(|column| (column.to_string(), json!(true)))
            .collect();
        let by_name = Map::from_iter([("name".to_string(), json!("ASC"))]);
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&by_name),
                0,
                limit,
                self.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }
}

/// The words a typed text is looked for by, in any order, as every other picker does (`SearchWords`
/// of the Dashboard): "alpha primary" finds "Alpha Service - Team X - Primary" (#14304). A dash or
/// a slash that stands alone joins the parts of a name and is none of them, so it is looked for
/// only when nothing else is typed.
fn search_words(text: &str) -> Vec<&str> {
    let joins_words = |word: &str| word.chars().all(|sign| "-–—_/\\|:;,.·•()[]".contains(sign));
    let (joins, mut words): (Vec<&str>, Vec<&str>) =
        text.split_whitespace().partition(|word| joins_words(word));
    if words.is_empty() {
        words = joins;
    }
    words.truncate(MAX_WORDS);
    words
}

/// One page of two: the rows of `first`, then those of `rest`, each once, `limit` of them at most
/// (`mergePages`).
fn one_page(first: Vec<PgRow>, rest: Vec<PgRow>, limit: u32) -> Vec<PgRow> {
    let mut seen: HashSet<String> = HashSet::new();
    first
        .into_iter()
        .chain(rest)
        .filter(|row| {
            let id = row.get("_id").and_then(Value::as_str);
            id.is_some_and(|id| seen.insert(id.to_string()))
        })
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .collect()
}

fn name_of(row: &PgRow) -> &str {
    row.get("name").and_then(Value::as_str).unwrap_or_default()
}

/// Where a resource called `name` stands among the matches: the one called what was typed first,
/// then those whose name starts with it, then the others (`rankMatches`). `typed` is in lower
/// case.
fn rank(name: &str, typed: &str) -> u8 {
    let name = name.trim().to_lowercase();
    if typed.is_empty() || name == typed {
        0
    } else if name.starts_with(typed) {
        1
    } else {
        2
    }
}

/// A resource as the picker is told it: its ID, its name, and its detail when that says something
/// else (`toMatch`).
fn as_match(row: &PgRow, detail_field: Option<&str>) -> Option<Value> {
    let id = row.get("_id")?.as_str()?;
    let name = name_of(row);
    let mut found = Map::from_iter([
        ("_id".to_string(), json!(id)),
        ("name".to_string(), json!(name)),
    ]);
    let detail = detail_field
        .and_then(|field| row.get(field)?.as_str())
        .map(str::trim)
        .filter(|detail| !detail.is_empty())
        .filter(|detail| detail.to_lowercase() != name.trim().to_lowercase());
    if let Some(detail) = detail {
        found.insert("detail".to_string(), json!(detail));
    }
    Some(Value::Object(found))
}

/// `POST /affected-resources/search`: of each kind that `kinds` names, how many resources match
/// the text and the first of them, how many match of each that `countKinds` names, and which
/// kinds the person may not read.
pub(super) async fn search_affected_resources(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let Some(Json(Value::Object(body))) = body else {
        return Err(DomainError::BadData(
            "The search must be a JSON object with search and kinds.".to_string(),
        ));
    };
    let mut props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body.clone()),
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    let request = SearchRequest::parse(&body)?;
    let service = pg_service_for_request(&state).ok_or_else(|| {
        DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
    })?;
    props.tenant_id = Some(project_id.clone());
    props.is_multi_tenant_request = false;
    let search = ResourceSearch {
        service: &service,
        props: &props,
        project_id: &project_id,
        text: &request.text,
    };

    let listed = request
        .kinds
        .iter()
        .map(|kind| (*kind, request.limit_per_kind));
    let counted = request.count_kinds.iter().map(|kind| (*kind, 0));
    let asked: Vec<(&'static ResourceKind, u32)> = listed.chain(counted).collect();
    let reads: Vec<_> = asked
        .iter()
        .map(|(kind, limit)| search.read_kind(kind, *limit))
        .collect();
    let reads: Vec<Result<KindRead, DbError>> = stream::iter(reads)
        .buffered(KINDS_READ_AT_ONCE)
        .collect()
        .await;

    let mut kinds: Vec<Value> = Vec::new();
    let mut counts: Vec<Value> = Vec::new();
    let mut unreadable_kinds: Vec<&'static str> = Vec::new();
    let mut failure: Option<DbError> = None;
    for ((kind, limit), read) in asked.into_iter().zip(reads) {
        match read {
            Ok(KindRead::Found { count, .. }) if limit == 0 => {
                counts.push(json!({ "kind": kind.name, "count": count }));
            }
            Ok(KindRead::Found { count, matches }) => {
                kinds.push(json!({ "kind": kind.name, "count": count, "matches": matches }));
            }
            Ok(KindRead::Unreadable) => unreadable_kinds.push(kind.name),
            Err(error) => {
                tracing::error!(
                    kind = kind.name,
                    error = %error,
                    "The search for affected resources could not read a kind"
                );
                failure.get_or_insert(error);
            }
        }
    }
    // A kind that could not be read is left out, so that the person still finds the others. When
    // none could be, there is nothing found to answer with.
    if let Some(error) = failure.filter(|_| kinds.is_empty() && counts.is_empty()) {
        return Err(error.into());
    }
    Ok(json_no_cache(&json!({
        "kinds": kinds,
        "counts": counts,
        "unreadableKinds": unreadable_kinds,
    })))
}
