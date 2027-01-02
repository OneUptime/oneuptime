//! What a connected cloud says of its resources: one of them, as the inventory of its account
//! lists it, with what stands around it; and the connected accounts, with what each holds
//! (`Common/Server/Utils/AI/Toolbox/CloudTools.ts`). What changed in an account is in
//! `recent_changes`.
//!
//! Names, tags and properties were written in the customer's cloud: they are data, and redacted
//! like any other field.

use std::borrow::Cow;
use std::collections::BTreeSet;

use ou_ai::setup_actions::words::{text as said, Sentence};
use ou_db_pg::{wildcard_batches, PgRow};
use ou_domain_core::cloud_reads::changes::{
    last_segment, IndexedResource, ResourceIndex, TouchedResource,
};
use ou_domain_core::cloud_reads::inventory::{normalize_endpoints, read_tags};
use ou_domain_core::cloud_tags::catalog::type_label;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::super::args::Args;
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::read::{is_set, moment_text, number, plain, text, value_of, Page, Reader};
use super::super::serialize::{serialize_rows, HIDE_ALL};
use super::super::shown::figure;
use super::super::ToolOutput;

/// The clouds OneUptime connects to (`CloudProvider`).
const PROVIDERS: [&str; 3] = ["aws", "azure", "gcp"];

/// The most resources read to name what stands around one.
const MAX_NEIGHBOURS: u32 = 2_000;

/// The most relationships one answer tells, both ways together.
const MAX_RELATIONSHIPS: usize = 40;

/// The most regions, and types, an account is told with.
const MAX_COUNTED: usize = 10;

/// A row whose fields may be named by the customer's cloud, as tags are.
type CloudRow = Vec<(Cow<'static, str>, Value)>;

fn section(name: &'static str) -> CloudRow {
    vec![("section".into(), json!(name))]
}

/// How a resource stands to another, in words (`CLOUD_RELATIONSHIP_LABELS`); none for a kind
/// OneUptime does not know.
fn relationship_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "runs-in" => "Runs in",
        "part-of" => "Part of",
        "routes-to" => "Sends traffic to",
        "protected-by" => "Protected by",
        "attached-to" => "Attached to",
        "dead-letters-to" => "Dead letters go to",
        _ => return None,
    })
}

/// The relationships the inventory lists on `resource`: how each is said, and the resource it
/// names, as its cloud does.
fn listed_on(resource: &PgRow) -> Vec<(&'static str, TouchedResource)> {
    plain(resource, "cloudRelationships")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter_map(|entry| {
            let named = TouchedResource {
                id: text(entry, "target")?,
                resource_type: text(entry, "targetType"),
            };
            Some((relationship_label(&text(entry, "kind")?)?, named))
        })
        .collect()
}

/// A resource as the index of an account's names knows it; none for one its cloud did not name.
fn indexed(resource: &PgRow) -> Option<IndexedResource> {
    Some(IndexedResource {
        id: Uuid::parse_str(&text(resource, "_id")?).ok()?,
        name: text(resource, "name").unwrap_or_default(),
        provider_resource_id: text(resource, "providerResourceId")?,
        resource_type: text(resource, "cloudResourceType").unwrap_or_default(),
    })
}

/// Whether `named` can be a resource of the type `kind`: a subnet called "web" is not the
/// instance called "web".
fn can_be(named: &TouchedResource, kind: &str) -> bool {
    named
        .resource_type
        .as_ref()
        .is_none_or(|wanted| wanted.to_lowercase() == kind.to_lowercase())
}

/// One relationship as an answer tells it, with the resource at its other end: by its name, or by
/// the id its cloud gave it when it has none, or is none of those that were read.
fn relationship_row(
    label: &str,
    direction: &str,
    (named, kind): (&str, &str),
    other: Option<&IndexedResource>,
) -> CloudRow {
    let name = other
        .map(|other| other.name.as_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(named);
    let mut row = section("relationship");
    row.extend([
        ("relationship".into(), json!(label)),
        ("direction".into(), json!(direction)),
        ("other".into(), json!(name)),
        ("otherType".into(), json!(kind)),
        (
            "otherCloudResourceId".into(),
            json!(other.map(|other| other.id.to_string())),
        ),
    ]);
    row
}

/// What stands around `resource`, by name (`resolveCloudRelationships`): what it names itself
/// ("out"), then what names it ("in"), as a load balancer names the instances behind it. A short
/// name that two of the `neighbours` answer to is not guessed.
fn relationships_of(resource: &PgRow, neighbours: &[PgRow]) -> Vec<CloudRow> {
    let known: Vec<IndexedResource> = neighbours.iter().filter_map(indexed).collect();
    let index = ResourceIndex::new(&known);
    let mut rows: Vec<CloudRow> = listed_on(resource)
        .iter()
        .map(|(label, named)| {
            let other = index
                .find(named)
                .and_then(|found| known.iter().find(|other| other.id == found.id))
                .filter(|other| can_be(named, &other.resource_type));
            let kind = named
                .resource_type
                .as_deref()
                .or(other.map(|other| other.resource_type.as_str()))
                .unwrap_or_default();
            relationship_row(label, "out", (&named.id, kind), other)
        })
        .collect();
    let Some(own) = indexed(resource) else {
        return rows;
    };
    let itself = ResourceIndex::new(std::slice::from_ref(&own));
    for neighbour in neighbours {
        let Some(other) = indexed(neighbour).filter(|other| other.id != own.id) else {
            continue;
        };
        for (label, named) in listed_on(neighbour) {
            if can_be(&named, &own.resource_type) && itself.find(&named).is_some() {
                let ends = (
                    other.provider_resource_id.as_str(),
                    other.resource_type.as_str(),
                );
                rows.push(relationship_row(label, "in", ends, Some(&other)));
            }
        }
    }
    rows
}

/// A pattern that finds what ends in `end`, none of whose characters stands for another.
fn ending_in(end: &str) -> String {
    let mut glob = String::from("*");
    for c in end.chars() {
        if matches!(c, '\\' | '*' | '?') {
            glob.push('\\');
        }
        glob.push(c);
    }
    glob
}

/// The resources of `resource`'s account that it may name, and those that may name it, as far as
/// the caller may read them: whichever way a cloud names a resource, the name ends the same.
async fn neighbours_of(read: Reader<'_>, resource: &PgRow) -> Result<Vec<PgRow>, ToolError> {
    let Some(account) = text(resource, "cloudAccountId") else {
        return Ok(Vec::new());
    };
    // Those an answer does not tell of need no name.
    let ends: BTreeSet<String> = listed_on(resource)
        .into_iter()
        .take(MAX_RELATIONSHIPS)
        .map(|(_, named)| ending_in(last_segment(named.id.trim())))
        .collect();
    // One search for them all, unless their names are longer than one looks for.
    let mut searches: Vec<Vec<Value>> = wildcard_batches(ends)
        .into_iter()
        .map(|ends| vec![json!({ "providerResourceId": { "_type": "Wildcard", "value": ends } })])
        .collect();
    if let Some(id) = text(resource, "providerResourceId") {
        let end = last_segment(id.trim());
        let names_it = json!({ "cloudRelationships": { "_type": "Search", "value": end } });
        match searches.first_mut() {
            Some(first) => first.push(names_it),
            None => searches.push(vec![names_it]),
        }
    }
    let mut neighbours: Vec<PgRow> = Vec::new();
    let mut known = BTreeSet::new();
    for groups in searches {
        let found = read
            .records(
                "CloudResource",
                json!({
                    "projectId": read.project_id(),
                    "cloudProvider": value_of(resource, "cloudProvider"),
                    // The same account, in whatever case its id is written.
                    "cloudAccountId": { "_type": "Wildcard", "value": account },
                    "filterGroups": {
                        "_type": "FilterGroups", "match": "AnyOf", "groups": groups,
                    },
                }),
                json!({
                    "_id": true, "name": true, "providerResourceId": true,
                    "cloudResourceType": true, "cloudRelationships": true,
                }),
                json!({ "name": "ASC" }),
                Page::first(MAX_NEIGHBOURS),
            )
            .await?;
        neighbours.extend(
            found
                .into_iter()
                .filter(|other| known.insert(text(other, "_id"))),
        );
    }
    Ok(neighbours)
}

/// The values of `value`, each named by the path to it (`flattenCloudProperties`), a list's in
/// one.
fn flatten(value: &Value, path: &str, row: &mut CloudRow) {
    match value {
        Value::Null => {}
        Value::Object(fields) => {
            for (key, field) in fields {
                match path.is_empty() {
                    true => flatten(field, key, row),
                    false => flatten(field, &format!("{path}.{key}"), row),
                }
            }
        }
        Value::Array(items) => {
            let items: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect();
            row.push((path.to_owned().into(), json!(items.join(", "))));
        }
        value => row.push((path.to_owned().into(), value.clone())),
    }
}

/// The JSON of the column `key`, flat, as a section of its own; none when it holds nothing.
fn flat_section(resource: &PgRow, key: &str, name: &'static str) -> Option<CloudRow> {
    let mut row = section(name);
    flatten(
        plain(resource, key).filter(|value| value.is_object())?,
        "",
        &mut row,
    );
    (row.len() > 1).then_some(row)
}

/// What a resource's inventory says of it, before what stands around it.
fn inventory_of(resource: &PgRow) -> Vec<CloudRow> {
    let value = |key: &str| value_of(resource, key);
    let provider = text(resource, "cloudProvider").unwrap_or_default();
    let kind = text(resource, "cloudResourceType")
        .map(|kind| format!("{} ({kind})", type_label(&provider, &kind)));
    let mut about = section("resource");
    about.extend([
        ("name".into(), value("name")),
        ("description".into(), value("description")),
        ("provider".into(), json!(provider)),
        ("type".into(), json!(kind)),
        ("account".into(), value("cloudAccountId")),
        ("region".into(), value("cloudRegion")),
        ("resourceGroup".into(), value("cloudResourceGroup")),
        ("providerResourceId".into(), value("providerResourceId")),
        ("health".into(), value("healthSeverity")),
        (
            "listedByInventoryAt".into(),
            moment_text(resource, "inventoriedAt"),
        ),
        (
            "metricsLastSeenAt".into(),
            moment_text(resource, "lastSeenAt"),
        ),
        (
            "archived".into(),
            json!(is_set(resource, "isArchived").then_some("yes")),
        ),
    ]);
    let mut rows = vec![about];
    let tags = read_tags(plain(resource, "cloudTags"));
    if !tags.is_empty() {
        let mut row = section("tags");
        row.extend(tags.into_iter().map(|(key, tag)| (key.into(), json!(tag))));
        rows.push(row);
    }
    rows.extend(flat_section(resource, "cloudProperties", "properties"));
    rows.extend(
        flat_section(resource, "cloudReadings", "readings").map(|mut row| {
            row.insert(
                1,
                ("readAt".into(), moment_text(resource, "cloudReadingsAt")),
            );
            row
        }),
    );
    let hosts = plain(resource, "cloudEndpoints").and_then(Value::as_array);
    let hosts = normalize_endpoints(hosts.into_iter().flatten().map(Some));
    if !hosts.is_empty() {
        let mut row = section("endpoints");
        row.push(("hosts".into(), json!(hosts.join(", "))));
        rows.push(row);
    }
    rows
}

/// `query_cloud_resource`: one resource as its cloud describes it, and what stands around it.
pub(super) async fn query_cloud_resource(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let id = args
        .string("cloudResourceId")
        .filter(|id| Uuid::parse_str(id).is_ok())
        .ok_or_else(|| {
            ToolError::bad_data("cloudResourceId must be a valid OneUptime UUID. Resolve cloud resources with query_telemetry_resources (resourceType CloudResource).")
        })?;
    let resource = read
        .records(
            "CloudResource",
            json!({ "_id": id, "projectId": read.project_id() }),
            json!({
                "_id": true, "name": true, "description": true, "cloudProvider": true,
                "cloudAccountId": true, "cloudRegion": true, "cloudResourceGroup": true,
                "cloudResourceType": true, "providerResourceId": true, "cloudTags": true,
                "cloudProperties": true, "cloudRelationships": true, "cloudEndpoints": true,
                "cloudReadings": true, "cloudReadingsAt": true, "healthSeverity": true,
                "inventoriedAt": true, "lastSeenAt": true, "isArchived": true,
            }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            ToolError::bad_data("Cloud resource not found or you do not have access to it.")
        })?;
    let neighbours = neighbours_of(read, &resource).await?;
    let mut rows = inventory_of(&resource);
    let mut related = relationships_of(&resource, &neighbours);
    let more = related.len().saturating_sub(MAX_RELATIONSHIPS);
    related.truncate(MAX_RELATIONSHIPS);
    rows.extend(related);
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.is_truncated |= more > 0;
    if plain(&resource, "inventoriedAt").is_none() {
        result.text.push_str("\nThe account's inventory has not listed this resource: it is known from its metrics only, so it has no tags, properties or relationships here.");
    }
    if more > 0 {
        result
            .text
            .push_str(&format!("\n{more} more relationships are not listed."));
    }
    if neighbours.len() >= MAX_NEIGHBOURS as usize {
        result.text.push_str("\nThe account holds more resources that may be related to this one than were read, so some of its relationships may be missing here.");
    }
    let label = match text(&resource, "name") {
        Some(name) => Sentence::of("{{name}} (inventory)", vec![("name", said(name))]),
        None => Sentence::plain("Cloud resource (inventory)"),
    };
    Ok(ToolOutput::of(
        result,
        label,
        CitationTarget::page("TelemetryResourceView")
            .with("resourceType", "CloudResource")
            .with("resourceId", id),
    ))
}

/// The first entries of an account's `summary` in `list`, each named by its `key` with how many
/// resources it has, and how many more entries there are (`readCloudAccountResourceSummary`).
fn counted(
    summary: Option<&Map<String, Value>>,
    (list, key): (&str, &str),
    name_of: impl Fn(&str) -> String,
) -> Option<String> {
    let entries: Vec<String> = summary?
        .get(list)?
        .as_array()?
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|entry| {
            let name = name_of(&text(entry, key)?);
            Some(format!("{name} ({})", number(entry, "count")?))
        })
        .collect();
    let more = entries.len().saturating_sub(MAX_COUNTED);
    let first = entries[..entries.len() - more].join(", ");
    match (first.is_empty(), more) {
        (true, _) => None,
        (false, 0) => Some(first),
        (false, more) => Some(format!("{first}, and {more} more")),
    }
}

fn account_row(account: &PgRow) -> CloudRow {
    let value = |key: &str| value_of(account, key);
    let provider = text(account, "provider").unwrap_or_default();
    let summary = plain(account, "resourceSummary").and_then(Value::as_object);
    let resources = plain(account, "resourceCount")
        .or_else(|| summary?.get("resourceCount"))
        .cloned();
    vec![
        ("id".into(), value("_id")),
        ("name".into(), value("name")),
        ("description".into(), value("description")),
        ("cloud".into(), json!(provider)),
        ("accountId".into(), value("accountId")),
        ("nameInCloud".into(), value("providerAccountName")),
        ("resources".into(), json!(resources)),
        (
            "regions".into(),
            json!(counted(summary, ("regions", "region"), str::to_owned)),
        ),
        (
            "topTypes".into(),
            json!(counted(summary, ("types", "type"), |kind| type_label(
                &provider, kind
            ))),
        ),
        ("lastReadAt".into(), moment_text(account, "lastSeenAt")),
        (
            "lastListedInFullAt".into(),
            moment_text(account, "inventoryListedAt"),
        ),
        (
            "isAiInvestigationEnabled".into(),
            value("isAiInvestigationEnabled"),
        ),
        ("isAiLogReadEnabled".into(), value("isAiLogReadEnabled")),
        ("aiRemediationMode".into(), value("aiRemediationMode")),
        (
            "aiAccessLastVerifiedAt".into(),
            moment_text(account, "aiAccessLastVerifiedAt"),
        ),
        ("aiAccessLastError".into(), value("aiAccessLastError")),
    ]
}

/// `query_cloud_accounts`: the connected accounts, the one that holds most first.
pub(super) async fn query_cloud_accounts(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let page = Page::asked(&args, 25, 50);
    let mut query = Map::new();
    let id = args.string("cloudAccountRecordId");
    if let Some(id) = id {
        if Uuid::parse_str(id).is_err() {
            return Err(ToolError::bad_data("cloudAccountRecordId must be a cloud account's OneUptime UUID (as its page names it), not its id in its cloud. Leave it out to list every account, or pass search with the account's id in its cloud."));
        }
        query.insert("_id".to_owned(), json!(id));
    }
    if let Some(asked) = args.string("provider") {
        let provider = PROVIDERS
            .iter()
            .find(|provider| provider.eq_ignore_ascii_case(asked))
            .ok_or_else(|| {
                ToolError::bad_data(format!(
                    "provider \"{asked}\" is not a cloud that is connected to OneUptime. Valid values: {}.",
                    PROVIDERS.join(", ")
                ))
            })?;
        query.insert("provider".to_owned(), json!(provider));
    }
    if let Some(words) = args.string("search") {
        let columns = ["name", "accountId", "providerAccountName"];
        query.insert(
            "search".to_owned(),
            json!({ "_type": "MultiSearch", "fields": columns, "value": words }),
        );
    }
    let accounts = read
        .records(
            "CloudAccount",
            Value::Object(query.clone()),
            json!({
                "_id": true, "name": true, "description": true, "provider": true,
                "accountId": true, "providerAccountName": true, "resourceCount": true,
                "resourceSummary": true, "lastSeenAt": true, "inventoryListedAt": true,
                "isAiInvestigationEnabled": true, "isAiLogReadEnabled": true,
                "aiRemediationMode": true, "aiAccessLastVerifiedAt": true,
                "aiAccessLastError": true,
            }),
            json!({ "resourceCount": "DESC" }),
            page,
        )
        .await?;
    let total = read.count("CloudAccount", query).await?;
    let rows: Vec<CloudRow> = accounts.iter().map(account_row).collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = match (total, id) {
        (0, Some(_)) => {
            "No cloud account of this project has that id, or you may not read it.".to_owned()
        }
        (0, None) => "No cloud account is connected, or none matches. A cloud is connected under Cloud > Connect.".to_owned(),
        _ => page.saying_which_rows(rows.len(), total, &result.text),
    };
    // The accounts have no page the chat links to, as in Node.
    let count = vec![("count", figure(total))];
    let label = Sentence::of("Cloud accounts ({{count}})", count);
    Ok(ToolOutput::of(result, label, None))
}

#[cfg(test)]
mod tests {
    use super::super::super::read::object;
    use super::*;

    const INSTANCE: &str = "arn:aws:ec2:eu-west-1:123456789012:instance/i-0abc";
    const TARGETS: &str =
        "arn:aws:elasticloadbalancing:eu-west-1:123456789012:targetgroup/web/50dc";

    fn resource(id: u128, name: &str, (named, kind): (&str, &str), relationships: Value) -> PgRow {
        object(json!({
            "_id": Uuid::from_u128(id).to_string(), "name": name, "providerResourceId": named,
            "cloudResourceType": kind, "cloudRelationships": relationships,
        }))
    }

    /// A row as `relationship | direction | other | otherType`, and whether the other is known.
    fn told(rows: &[CloudRow]) -> Vec<(String, bool)> {
        rows.iter()
            .map(|row| {
                let row: Map<String, Value> = row
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.clone()))
                    .collect();
                let of = |key: &str| text(&row, key).unwrap_or_default();
                let words = ["relationship", "direction", "other", "otherType"].map(of);
                (
                    words.join(" | "),
                    text(&row, "otherCloudResourceId").is_some(),
                )
            })
            .collect()
    }

    #[test]
    fn what_stands_around_a_resource_is_told_both_ways_and_by_name() {
        let instance = resource(
            1,
            "web-1",
            (INSTANCE, "AWS::EC2::Instance"),
            json!([
                { "kind": "runs-in", "target": "subnet-0abc", "targetType": "AWS::EC2::Subnet" },
                { "kind": "protected-by", "target": "sg-0abc" },
                { "kind": "routes-to", "target": "arn:aws:sqs:eu-west-1:123456789012:gone" },
                { "kind": "likes", "target": "subnet-0abc" },
            ]),
        );
        let neighbours = [
            instance.clone(),
            resource(
                2,
                "private-a",
                (
                    "arn:aws:ec2:eu-west-1:123456789012:subnet/subnet-0abc",
                    "AWS::EC2::Subnet",
                ),
                json!([]),
            ),
            resource(
                3,
                "web targets",
                (TARGETS, "AWS::ElasticLoadBalancingV2::TargetGroup"),
                json!([
                    { "kind": "routes-to", "target": "I-0ABC", "targetType": "AWS::EC2::Instance" },
                    { "kind": "routes-to", "target": "i-0other", "targetType": "AWS::EC2::Instance" },
                ]),
            ),
            // Two groups answer to the same short name: neither is guessed.
            resource(
                4,
                "one",
                ("arn:a:sg/sg-0abc", "AWS::EC2::SecurityGroup"),
                json!([]),
            ),
            resource(
                5,
                "two",
                ("arn:b:sg/sg-0abc", "AWS::EC2::SecurityGroup"),
                json!([
                    { "kind": "attached-to", "target": "i-0abc", "targetType": "AWS::EC2::Volume" },
                ]),
            ),
        ];
        assert_eq!(
            told(&relationships_of(&instance, &neighbours)),
            [
                (
                    "Runs in | out | private-a | AWS::EC2::Subnet".to_owned(),
                    true
                ),
                ("Protected by | out | sg-0abc | ".to_owned(), false),
                (
                    "Sends traffic to | out | arn:aws:sqs:eu-west-1:123456789012:gone | "
                        .to_owned(),
                    false
                ),
                (
                    "Sends traffic to | in | web targets | AWS::ElasticLoadBalancingV2::TargetGroup"
                        .to_owned(),
                    true
                ),
            ]
        );
    }

    #[test]
    fn a_setting_is_named_by_the_path_to_it() {
        let database = object(json!({ "cloudProperties": {
            "engine": "postgres", "storage": { "gb": 100, "encrypted": true, "note": null },
            "zones": ["a", "b", 3],
        } }));
        let row = flat_section(&database, "cloudProperties", "properties").unwrap_or_default();
        let fields: Vec<(&str, &Value)> = row
            .iter()
            .map(|(key, value)| (key.as_ref(), value))
            .collect();
        for (key, value) in [
            ("section", json!("properties")),
            ("engine", json!("postgres")),
            ("storage.gb", json!(100)),
            ("storage.encrypted", json!(true)),
            ("zones", json!("a, b, 3")),
        ] {
            assert!(fields.contains(&(key, &value)), "{key}: {fields:?}");
        }
        assert_eq!(fields.len(), 5, "{fields:?}");
        let bare = object(json!({ "cloudProperties": {} }));
        assert!(flat_section(&bare, "cloudProperties", "properties").is_none());
    }

    #[test]
    fn an_account_says_how_many_more_regions_it_has() {
        let regions: Vec<Value> = (0..12)
            .map(|at| json!({ "region": format!("r{at}"), "count": 20 - at }))
            .collect();
        let summary = object(json!({ "regions": regions, "types": [{ "type": "x" }] }));
        let told = |list, key| counted(Some(&summary), (list, key), str::to_owned);
        let regions = told("regions", "region").unwrap_or_default();
        assert!(regions.starts_with("r0 (20), r1 (19), "), "{regions}");
        assert!(regions.ends_with("r9 (11), and 2 more"), "{regions}");
        assert_eq!(told("types", "type"), None);
        assert_eq!(counted(None, ("regions", "region"), str::to_owned), None);
    }
}
