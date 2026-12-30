//! What each guide of the reference shows beside its words: the examples, and the numbers and
//! names the server keeps to.

use super::catalog::ReferenceCatalog;
use super::navigation::{Navigation, DATA_TYPES_SECTION, RESOURCES_SECTION};
use super::request_examples::{ExampleRequest, RequestExamples, Sample};
use super::words::ReferenceWords;
use ou_admin::support_bundle_probes::SUPPORT_QUEUE_NAMES;
use ou_schema_ir::{permission_display_title, OPENAPI_SPEC_GROUPS};
use ou_security::http_guards::DEFAULT_REQUEST_BODY_BYTES;
use ou_wire::{DEFAULT_LIMIT, LIMIT_MAX};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::LazyLock;

/// A guide.
#[derive(Debug)]
pub(super) struct Guide {
    /// The last part of its address.
    pub(super) slug: &'static str,
    pub(super) view: &'static str,
    /// The group of the locales' `pages` that holds its words: none for the status page's.
    words: Option<&'static str>,
    /// The key of its name in the navigation: none for a page the navigation does not list.
    pub(super) label: Option<&'static str>,
}

const MASTER_ADMIN_GUIDE: &str = "master-admin-apis";

/// The guides in the order they are read.
const GUIDES: [Guide; 9] = [
    Guide {
        slug: "introduction",
        view: "introduction.html",
        words: Some("introduction"),
        label: Some("ui.introductionLink"),
    },
    Guide {
        slug: "authentication",
        view: "authentication.html",
        words: Some("authentication"),
        label: Some("ui.authenticationLink"),
    },
    Guide {
        slug: "pagination",
        view: "pagination.html",
        words: Some("pagination"),
        label: Some("ui.paginationLink"),
    },
    Guide {
        slug: "permissions",
        view: "permissions.html",
        words: Some("permissions"),
        label: Some("ui.permissionsLink"),
    },
    Guide {
        slug: "data-types",
        view: "data_types.html",
        words: Some("dataTypesGuide"),
        label: Some("ui.dataTypesLink"),
    },
    Guide {
        slug: "errors",
        view: "errors.html",
        words: Some("errors"),
        label: Some("ui.errorsLink"),
    },
    Guide {
        slug: "openapi",
        view: "openapi.html",
        words: Some("openapi"),
        label: Some("ui.openApiSpecLink"),
    },
    Guide {
        slug: MASTER_ADMIN_GUIDE,
        view: "master_admin_apis.html",
        words: Some("masterAdminApis"),
        label: Some("ui.masterAdminApisLink"),
    },
    Guide {
        slug: "status",
        view: "status.html",
        words: None,
        label: None,
    },
];

/// The guides of a server: the master admin APIs' only on a self-hosted one, which alone can
/// have a master API key.
pub(super) fn guides_of(is_billing_enabled: bool) -> impl Iterator<Item = &'static Guide> {
    let guides = GUIDES.iter();
    guides.filter(move |guide| !is_billing_enabled || guide.slug != MASTER_ADMIN_GUIDE)
}

impl Guide {
    /// The title and the description its page has for browsers and search engines.
    pub(super) fn title_and_description(
        &self,
        words: &ReferenceWords,
        lang: &str,
    ) -> (String, String) {
        match self.words {
            Some(group) => (
                words.text(lang, &format!("pages.{group}.metaTitle")),
                words.text(lang, &format!("pages.{group}.metaDescription")),
            ),
            None => ("Status".to_string(), "200 - Success".to_string()),
        }
    }
}

/// How many resources of a group the introduction names before it says how many more there are.
const RESOURCES_NAMED: usize = 5;

/// Permissions of one kind, as the guide lists them.
#[derive(Debug, Deserialize)]
struct PermissionGroup {
    group: String,
    permissions: Vec<DescribedPermission>,
}

/// A permission and what it lets its holder do.
#[derive(Debug, Deserialize)]
struct DescribedPermission {
    permission: String,
    description: String,
}

/// Every permission a team or an API key can be given. The file is this crate's own, and a test
/// reads it.
static PERMISSION_GROUPS: LazyLock<Vec<PermissionGroup>> =
    LazyLock::new(|| serde_json::from_str(include_str!("permissions.json")).unwrap_or_default());

/// What `permission` allows, if a team or an API key can be given it.
pub(super) fn permission_description(permission: &str) -> Option<&'static str> {
    let mut listed = PERMISSION_GROUPS
        .iter()
        .flat_map(|group| &group.permissions);
    let one = listed.find(|one| one.permission == permission)?;
    Some(&one.description)
}

/// The status codes the errors guide explains, each with its color (`pages.errors.status400`).
const STATUSES: [(&str, &str); 10] = [
    ("2xx", "success"),
    ("400", "warn"),
    ("401", "warn"),
    ("402", "warn"),
    ("404", "warn"),
    ("413", "warn"),
    ("422", "warn"),
    ("429", "warn"),
    ("4xx", "warn"),
    ("5xx", "danger"),
];

/// The refusals an answer names (`refusalCode`), each with the key of its words.
const REFUSALS: [(&str, &str); 4] = [
    ("name_taken", "refusalNameTaken"),
    ("name_taken_by_archived", "refusalNameTakenByArchived"),
    ("value_taken", "refusalValueTaken"),
    ("value_taken_by_archived", "refusalValueTakenByArchived"),
];

/// The master admin APIs: where each is, the key of its words, whether only the Enterprise
/// Edition has it, and the query parameters it takes.
const MASTER_ADMIN_ENDPOINTS: [(&str, &str, bool, &[&str]); 15] = [
    ("/overview", "overview", true, &[]),
    ("/doctor", "doctor", false, &["live"]),
    (
        "/findings-history",
        "findingsHistory",
        false,
        &["days", "timezone"],
    ),
    ("/queues", "queues", true, &[]),
    ("/queues/{queueName}/failed-jobs", "failedJobs", true, &[]),
    ("/clickhouse-capacity", "clickhouseCapacity", false, &[]),
    ("/clickhouse-cluster", "clickhouseCluster", true, &[]),
    (
        "/clickhouse-telemetry-ingestion",
        "clickhouseTelemetryIngestion",
        true,
        &[],
    ),
    (
        "/clickhouse-telemetry-ingestion-by-project",
        "clickhouseTelemetryIngestionByProject",
        true,
        &[],
    ),
    ("/postgres-cluster", "postgresCluster", true, &[]),
    ("/redis", "redis", true, &[]),
    (
        "/instance-health-logs",
        "instanceHealthLogs",
        false,
        &["limit"],
    ),
    (
        "/logs",
        "logs",
        false,
        &[
            "level", "roles", "replica", "minutes", "search", "before", "limit",
        ],
    ),
    ("/migrations", "migrations", false, &[]),
    ("/support-bundle", "supportBundle", false, &[]),
];

const MASTER_ADMIN_PATH: &str = "/api/admin/health";

/// The filters the data types guide explains: where on the page, and what each is called.
const OPERATORS: [(&str, &str); 14] = [
    ("#select", "Select"),
    ("#sort", "Sort"),
    ("#equal-to", "EqualTo"),
    ("#not-equal-to", "NotEqual"),
    ("#equal-to-or-null", "EqualToOrNull"),
    ("#is-null", "IsNull"),
    ("#is-not-null", "NotNull"),
    ("#greater-than", "GreaterThan"),
    ("#greater-than-or-equal", "GreaterThanOrEqual"),
    ("#greater-than-or-null", "GreaterThanOrNull"),
    ("#less-than", "LessThan"),
    ("#less-than-or-equal", "LessThanOrEqual"),
    ("#less-than-or-null", "LessThanOrNull"),
    ("#includes", "Includes"),
];

const LOOP_CODE: &str = r#"async function listAllMonitors(apiKey: string) {
  const limit = 100;
  let skip = 0;
  const allMonitors = [];

  while (true) {
    const res = await fetch(`%ORIGIN%/api/monitor/get-list?skip=${skip}&limit=${limit}`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "ApiKey": apiKey,
      },
      body: JSON.stringify({ select: { _id: true, name: true } }),
    });

    const { data, count } = await res.json();
    allMonitors.push(...data);
    skip += data.length;

    if (data.length === 0 || skip >= count) {
      break;
    }
  }

  return allMonitors;
}"#;

const RETRY_CODE: &str = r#"async function fetchWithRetry(url: string, init: RequestInit, maxAttempts = 4) {
  for (let attempt = 0; attempt < maxAttempts; attempt++) {
    const res = await fetch(url, init);
    if (res.status !== 429 && res.status < 500) {
      return res;
    }
    const retryAfter = Number(res.headers.get("Retry-After") || "0");
    const delayMs = retryAfter > 0 ? retryAfter * 1000 : Math.min(1000 * 2 ** attempt, 16000);
    await new Promise((resolve) => setTimeout(resolve, delayMs));
  }
  throw new Error("Request failed after maximum retry attempts");
}"#;

/// What a guide is drawn from.
pub(super) struct GuideSource<'a> {
    /// The server's own address.
    pub(super) origin: &'a str,
    pub(super) catalog: &'a ReferenceCatalog,
    pub(super) navigation: &'a Navigation,
}

/// `number` with commas between its thousands: 10,000.
fn grouped(number: u32) -> String {
    let digits = number.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// A monitor as a list answers it.
fn monitor(id: &str, name: &str, monitor_type: &str) -> Sample {
    Sample::object([
        ("_id", json!(id).into()),
        ("name", json!(name).into()),
        ("monitorType", json!(monitor_type).into()),
    ])
}

/// A page of a list as the server answers it.
fn page_of_a_list(data: Vec<Sample>, count: u32, skip: u32, limit: u32) -> Sample {
    Sample::object([
        ("data", Sample::List(data)),
        ("count", json!(count).into()),
        ("skip", json!(skip).into()),
        ("limit", json!(limit).into()),
    ])
}

fn introduction(source: &GuideSource<'_>) -> Value {
    let request = ExampleRequest {
        method: "POST",
        url: format!("{}/api/monitor/get-list", source.origin),
        body: Some(Sample::object([
            ("query", Sample::Object(Vec::new())),
            ("select", Sample::select(&["_id", "name", "monitorType"])),
            ("limit", json!(DEFAULT_LIMIT).into()),
            ("skip", json!(0).into()),
        ])),
    };
    let monitors = vec![
        monitor(
            "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
            "Production API",
            "API",
        ),
        monitor(
            "f0e1d2c3-b4a5-6789-0abc-def123456789",
            "Marketing Website",
            "Website",
        ),
    ];
    let featured = source.catalog.featured_resources().into_iter();
    let featured = featured.map(|resource| {
        json!({
            "path": resource.path,
            "apiPath": format!("/api{}", resource.crud_api_path),
            "name": resource.name,
            "description": resource.description,
        })
    });
    let groups = source.navigation.groups_of(RESOURCES_SECTION).iter();
    let groups = groups.map(|group| {
        let (named, others) = group.items.split_at(group.items.len().min(RESOURCES_NAMED));
        json!({
            "title": group.title,
            "total": group.items.len(),
            "preview": named,
            "remaining": others.len(),
            "nextSlug": others.first().map(|item| &item.slug),
        })
    });
    json!({
        "apiBaseUrl": format!("{}/api", source.origin),
        "defaultLimit": DEFAULT_LIMIT,
        "maxLimit": grouped(LIMIT_MAX),
        "maxBody": format!("{} MB", DEFAULT_REQUEST_BODY_BYTES / (1024 * 1024)),
        "quickstartExamples": RequestExamples::of(&request),
        "quickstartResponse": page_of_a_list(monitors, 2, 0, DEFAULT_LIMIT).to_json(2),
        "featuredResources": featured.collect::<Vec<_>>(),
        "resourceGroups": groups.collect::<Vec<_>>(),
    })
}

fn authentication(source: &GuideSource<'_>) -> Value {
    let request = ExampleRequest {
        method: "POST",
        url: format!("{}/api/monitor/get-list?skip=0&limit=10", source.origin),
        body: Some(Sample::object([(
            "select",
            Sample::select(&["name", "monitorType"]),
        )])),
    };
    json!({ "authExamples": RequestExamples::of(&request) })
}

fn pagination(source: &GuideSource<'_>) -> Value {
    let request = Sample::object([
        ("select", Sample::select(&["name", "monitorType"])),
        ("query", Sample::Object(Vec::new())),
        (
            "sort",
            Sample::object([("createdAt", json!("DESC").into())]),
        ),
    ]);
    let monitors = vec![
        monitor(
            "a39d997a-026c-44b2-8b02-7b2814d886d2",
            "API Health Check",
            "API",
        ),
        monitor(
            "b34e743e-1af5-4b0a-998f-1d421c22f7a1",
            "Marketing Website",
            "Website",
        ),
        monitor(
            "6a5aa129-0b3e-45b7-a7f6-b4b6df338a19",
            "Checkout Service",
            "API",
        ),
    ];
    json!({
        "defaultLimit": DEFAULT_LIMIT,
        "maxLimit": grouped(LIMIT_MAX),
        "requestCode": format!(
            "Request Headers:\n\nContent-Type: application/json\nApiKey: YOUR_API_KEY\n\nRequest Body:\n\n{}",
            request.to_json(4)
        ),
        "responseCode": page_of_a_list(monitors, 10, 0, 3).to_json(4),
        "loopCode": LOOP_CODE.replace("%ORIGIN%", source.origin),
    })
}

fn permissions() -> Value {
    let groups = PERMISSION_GROUPS.iter().map(|group| {
        let permissions = group.permissions.iter().map(|one| {
            json!({
                "permission": one.permission,
                "title": permission_display_title(&one.permission),
                "description": one.description,
            })
        });
        json!({
            "group": group.group,
            "slug": group.group.to_lowercase().replace(' ', "-"),
            "permissions": permissions.collect::<Vec<_>>(),
        })
    });
    let total: usize = PERMISSION_GROUPS
        .iter()
        .map(|group| group.permissions.len())
        .sum();
    json!({ "total": total, "permissionGroups": groups.collect::<Vec<_>>() })
}

fn errors() -> Value {
    let refused = Sample::object([
        (
            "error",
            json!("Label with the same name already exists.").into(),
        ),
        ("refusalCode", json!("name_taken").into()),
        (
            "takenById",
            json!("a1b2c3d4-e5f6-7890-abcd-ef1234567890").into(),
        ),
    ]);
    json!({
        "exampleResponse": refused.to_json(2),
        "retryCode": RETRY_CODE,
        "statuses": STATUSES.map(|(code, tone)| json!({ "code": code, "tone": tone })),
        "refusals": REFUSALS.map(|(code, key)| json!({ "code": code, "key": key })),
    })
}

fn openapi(source: &GuideSource<'_>) -> Value {
    json!({
        "hostUrl": format!("{}/", source.origin),
        "fullSpecUrl": format!("{}/api/openapi/spec", source.origin),
        "specGroups": OPENAPI_SPEC_GROUPS,
    })
}

fn master_admin_apis(source: &GuideSource<'_>) -> Value {
    let connected = |more: &[(&str, u64)]| {
        let more = more.iter().map(|(key, value)| (*key, json!(value).into()));
        let fields = std::iter::once(("connected", json!(true).into())).chain(more);
        Sample::Object(
            fields
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        )
    };
    let queues = [
        ("totalQueues", SUPPORT_QUEUE_NAMES.len()),
        ("healthyQueues", SUPPORT_QUEUE_NAMES.len()),
        ("failingQueues", 0),
        ("unavailableQueues", 0),
        ("failedJobs", 0),
        ("waitingJobs", 12),
        ("delayedJobs", 3),
        ("scheduledJobs", 140),
    ];
    let summary = Sample::object([
        (
            "postgres",
            connected(&[("databaseSizeInBytes", 1_073_741_824)]),
        ),
        ("clickhouse", connected(&[])),
        (
            "redis",
            connected(&[
                ("usedMemoryInBytes", 52_428_800),
                ("maxMemoryInBytes", 268_435_456),
            ]),
        ),
        (
            "queues",
            Sample::object(queues.map(|(key, value)| (key, json!(value).into()))),
        ),
    ]);
    json!({
        "basePath": MASTER_ADMIN_PATH,
        "endpoints": MASTER_ADMIN_ENDPOINTS.map(|(path, key, is_enterprise, parameters)| json!({
            "path": path,
            "key": key,
            "isEnterpriseEdition": is_enterprise,
            "parameters": parameters,
        })),
        "queueNames": SUPPORT_QUEUE_NAMES,
        "exampleRequest": format!(
            "curl --header \"ApiKey: {{master-api-key}}\" \\\n  {}{MASTER_ADMIN_PATH}/overview",
            source.origin
        ),
        "overviewExample": Sample::object([("summary", summary)]).to_json(2),
    })
}

/// The data types guide's examples: a request body with one filter, or with what it selects or
/// sorts by.
fn data_types(source: &GuideSource<'_>) -> Value {
    let filter = |field: &str, operator: &str, value: Option<Value>| {
        let mut held = vec![("_type".to_string(), json!(operator).into())];
        held.extend(value.map(|value| ("value".to_string(), value.into())));
        let query = vec![(field.to_string(), Sample::Object(held))];
        Sample::object([("query", Sample::Object(query))]).to_json(4)
    };
    let ten = |operator: &str| filter("age", operator, Some(json!(10)));
    let sort = |fields: Sample| Sample::object([("sort", fields)]).to_json(4);
    let types = source.navigation.groups_of(DATA_TYPES_SECTION).iter();
    json!({
        "operators": OPERATORS.map(|(href, label)| json!({ "href": href, "label": label })),
        "selectCode": Sample::object([("select", Sample::select(&["name"]))]).to_json(4),
        "sortCode": sort(Sample::object([("name", json!("ASC").into())])),
        "sortThroughRelationCode": sort(Sample::object([
            ("incidentSeverity", Sample::object([("order", json!("ASC").into())])),
            (
                "declaredAt",
                Sample::object([
                    ("direction", json!("DESC").into()),
                    ("nulls", json!("LAST").into()),
                ]),
            ),
        ])),
        "equalToCode": ten("EqualTo"),
        "notEqualToCode": filter("name", "NotEqual", Some(json!("Hello"))),
        "equalToOrNullCode": ten("EqualToOrNull"),
        "isNullCode": filter("age", "IsNull", None),
        "notNullCode": filter("age", "NotNull", None),
        "greaterThanCode": ten("GreaterThan"),
        "greaterThanOrEqualCode": ten("GreaterThanOrEqual"),
        "greaterThanOrNullCode": ten("GreaterThanOrNull"),
        "lessThanCode": ten("LessThan"),
        "lessThanOrEqualCode": ten("LessThanOrEqual"),
        "lessThanOrNullCode": ten("LessThanOrNull"),
        "includesCode": filter("labels", "Includes", Some(json!([
            "aaa00000-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
            "bbb00000-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
        ]))),
        "typeGroups": types
            .map(|group| json!({ "title": group.title, "items": group.items }))
            .collect::<Vec<_>>(),
    })
}

/// What the guide `page` shows: nothing for a page that is none, and for one that is words alone.
pub(super) fn page_data(page: &str, source: &GuideSource<'_>) -> Value {
    match page {
        "introduction" => introduction(source),
        "authentication" => authentication(source),
        "pagination" => pagination(source),
        "permissions" => permissions(),
        "errors" => errors(),
        "openapi" => openapi(source),
        "master-admin-apis" => master_admin_apis(source),
        "data-types" => data_types(source),
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::grant_ceiling::is_assignable_to_tenant;
    use std::collections::BTreeSet;

    #[test]
    fn every_permission_that_can_be_given_is_described() {
        let listed = || {
            PERMISSION_GROUPS
                .iter()
                .flat_map(|group| &group.permissions)
        };
        let undescribed = listed().find(|one| one.description.trim().is_empty());
        assert!(undescribed.is_none(), "{undescribed:?}");
        let described: BTreeSet<&str> = listed().map(|one| one.permission.as_str()).collect();
        assert_eq!(described.len(), listed().count());
        let permissions = ou_schema_ir::permission_titles().iter();
        let given: BTreeSet<&str> = permissions
            .map(|(permission, _)| *permission)
            .filter(|permission| is_assignable_to_tenant(permission))
            .collect();
        assert_eq!(described, given);
    }

    #[test]
    fn a_number_is_written_with_its_thousands_apart() {
        for (number, written) in [
            (7, "7"),
            (999, "999"),
            (1_000, "1,000"),
            (10_000, "10,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(grouped(number), written);
        }
    }
}
