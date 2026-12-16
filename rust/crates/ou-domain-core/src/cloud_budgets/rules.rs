//! A filter budget's rules, as Node's `Types/Cloud/CloudCostRules` reads them and
//! `CloudCostAllocationQuery` turns them into ClickHouse SQL: a rule matches a cost when all
//! of its conditions do, the rules when any of them does. What a condition reads beyond the
//! cost's own columns - the teams that own a resource, the labels of a resource or an account -
//! is read from PostgreSQL first (`CloudCostAllocationFacts`) and sent along.

use md5::{Digest, Md5};
use ou_db_ch::{ParamOptions, Statement};
use ou_model_hooks::js;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// At most this many rules a filter.
pub const MAX_RULES: usize = 25;
/// At most this many conditions a rule.
pub const MAX_CONDITIONS_PER_RULE: usize = 20;
/// At most this many values a condition.
pub const MAX_VALUES_PER_CONDITION: usize = 200;
/// A value's longest.
pub const RULE_VALUE_MAX_LENGTH: usize = 1024;
/// A tag key's longest.
pub const TAG_KEY_MAX_LENGTH: usize = 128;
/// A tag value's longest.
pub const TAG_VALUE_MAX_LENGTH: usize = 256;
/// The resources one read sends facts of; more are read in parts by the first character of
/// their hash (`CLOUD_COST_FACTS_PER_READ`).
pub const FACTS_PER_READ: usize = 8000;

/// A cost's resource, as ClickHouse hashes it to match the facts sent.
pub const RESOURCE_HASH_SQL: &str = "left(hex(MD5(resourceId)), 16)";

/// What a condition reads of a cost (`CloudCostRuleField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    /// The cost's cloud account (its row id).
    Account,
    /// Its cloud: aws, azure or gcp.
    Provider,
    /// Its service.
    Service,
    /// Its region.
    Region,
    /// Its resource's id.
    Resource,
    /// One of its tags.
    Tag,
    /// A team that owns its resource.
    OwnerTeam,
    /// A label of its resource or account.
    Label,
    /// The app platform environment it ran in.
    Environment,
    /// The app it ran for.
    App,
    /// The Kubernetes cluster it ran in.
    KubernetesCluster,
    /// The Kubernetes namespace it ran in.
    KubernetesNamespace,
}

impl Field {
    fn read(value: &str) -> Option<Self> {
        Some(match value {
            "account" => Self::Account,
            "provider" => Self::Provider,
            "service" => Self::Service,
            "region" => Self::Region,
            "resource" => Self::Resource,
            "tag" => Self::Tag,
            "ownerTeam" => Self::OwnerTeam,
            "label" => Self::Label,
            "environment" => Self::Environment,
            "app" => Self::App,
            "kubernetesCluster" => Self::KubernetesCluster,
            "kubernetesNamespace" => Self::KubernetesNamespace,
            _ => return None,
        })
    }

    /// How the field is written.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Provider => "provider",
            Self::Service => "service",
            Self::Region => "region",
            Self::Resource => "resource",
            Self::Tag => "tag",
            Self::OwnerTeam => "ownerTeam",
            Self::Label => "label",
            Self::Environment => "environment",
            Self::App => "app",
            Self::KubernetesCluster => "kubernetesCluster",
            Self::KubernetesNamespace => "kubernetesNamespace",
        }
    }

    /// The fields whose values are record ids (`CLOUD_COST_ID_FIELDS`).
    fn is_id_field(self) -> bool {
        matches!(
            self,
            Self::Account
                | Self::OwnerTeam
                | Self::Label
                | Self::Environment
                | Self::App
                | Self::KubernetesCluster
        )
    }

    /// `CLOUD_COST_FIELD_OPERATORS`.
    fn operators(self) -> &'static [Operator] {
        const CHOICE: &[Operator] = &[Operator::Is, Operator::IsNot];
        const TEXT: &[Operator] = &[
            Operator::Is,
            Operator::IsNot,
            Operator::Contains,
            Operator::DoesNotContain,
            Operator::StartsWith,
            Operator::EndsWith,
        ];
        const TAG: &[Operator] = &[
            Operator::Is,
            Operator::IsNot,
            Operator::Contains,
            Operator::DoesNotContain,
            Operator::StartsWith,
            Operator::EndsWith,
            Operator::Exists,
            Operator::DoesNotExist,
        ];
        match self {
            Self::Service | Self::Region | Self::Resource | Self::KubernetesNamespace => TEXT,
            Self::Tag => TAG,
            _ => CHOICE,
        }
    }
}

/// How a condition compares (`CloudCostRuleOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    /// Is one of the values.
    Is,
    /// Is none of them.
    IsNot,
    /// Contains one of them.
    Contains,
    /// Contains none of them.
    DoesNotContain,
    /// Starts with one of them.
    StartsWith,
    /// Ends with one of them.
    EndsWith,
    /// The tag is there.
    Exists,
    /// The tag is not there.
    DoesNotExist,
}

impl Operator {
    fn read(value: &str) -> Option<Self> {
        Some(match value {
            "is" => Self::Is,
            "isNot" => Self::IsNot,
            "contains" => Self::Contains,
            "doesNotContain" => Self::DoesNotContain,
            "startsWith" => Self::StartsWith,
            "endsWith" => Self::EndsWith,
            "exists" => Self::Exists,
            "doesNotExist" => Self::DoesNotExist,
            _ => return None,
        })
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Is => "is",
            Self::IsNot => "isNot",
            Self::Contains => "contains",
            Self::DoesNotContain => "doesNotContain",
            Self::StartsWith => "startsWith",
            Self::EndsWith => "endsWith",
            Self::Exists => "exists",
            Self::DoesNotExist => "doesNotExist",
        }
    }

    fn is_valueless(self) -> bool {
        matches!(self, Self::Exists | Self::DoesNotExist)
    }

    fn is_negated(self) -> bool {
        matches!(
            self,
            Self::IsNot | Self::DoesNotContain | Self::DoesNotExist
        )
    }
}

/// One condition of a rule (`CloudCostRuleCondition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    /// What it reads.
    pub field: Field,
    /// How it compares.
    pub operator: Operator,
    /// The tag's key, of a tag condition.
    pub key: Option<String>,
    /// What it compares with.
    pub values: Vec<String>,
}

/// A rule: all of its conditions (`CloudCostRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Its conditions.
    pub conditions: Vec<Condition>,
}

/// Node's `isIdText`: a hyphenated UUID, of either case.
fn is_id_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `readCloudCostRules`: the rules as stored, each condition checked; the first problem
/// found otherwise, in Node's words.
pub fn read_rules(value: Option<&Value>) -> Result<Vec<Rule>, String> {
    let rules = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(rules)) => rules,
        Some(_) => {
            return Err("A cost group's rules must be a list. Send each rule as an object with its conditions.".to_string());
        }
    };
    if rules.len() > MAX_RULES {
        return Err(format!(
            "A cost group can have at most {MAX_RULES} rules. Combine some of them, or split the group in two."
        ));
    }
    let mut read = Vec::with_capacity(rules.len());
    for (rule_index, rule) in rules.iter().enumerate() {
        let rule_number = rule_index + 1;
        let Some(conditions) = rule
            .as_object()
            .and_then(|r| r.get("conditions"))
            .and_then(Value::as_array)
        else {
            return Err(format!(
                "Rule {rule_number} must be an object with a list of conditions."
            ));
        };
        if conditions.is_empty() {
            return Err(format!(
                "Rule {rule_number} has no conditions. Add a condition, or remove the rule."
            ));
        }
        if conditions.len() > MAX_CONDITIONS_PER_RULE {
            return Err(format!(
                "Rule {rule_number} can have at most {MAX_CONDITIONS_PER_RULE} conditions."
            ));
        }
        let mut read_conditions = Vec::with_capacity(conditions.len());
        for (condition_index, condition) in conditions.iter().enumerate() {
            read_conditions.push(read_condition(condition, rule_number, condition_index + 1)?);
        }
        read.push(Rule {
            conditions: read_conditions,
        });
    }
    Ok(read)
}

fn read_condition(
    condition: &Value,
    rule_number: usize,
    condition_number: usize,
) -> Result<Condition, String> {
    let prefix = format!("Rule {rule_number}, condition {condition_number}");
    let Some(record) = condition.as_object() else {
        return Err(format!(
            "{prefix} must be an object with a field, an operator and values."
        ));
    };
    let Some(field) = record
        .get("field")
        .and_then(Value::as_str)
        .and_then(Field::read)
    else {
        return Err(format!(
            "{prefix} has no field OneUptime knows. Use one of: account, provider, service, region, resource, tag, ownerTeam, label, environment, app, kubernetesCluster, kubernetesNamespace."
        ));
    };
    let operator = record
        .get("operator")
        .and_then(Value::as_str)
        .and_then(Operator::read)
        .filter(|operator| field.operators().contains(operator));
    let Some(operator) = operator else {
        let allowed: Vec<&str> = field.operators().iter().map(|o| o.as_str()).collect();
        return Err(format!(
            "{prefix} cannot use that operator on {}. Use one of: {}.",
            field.as_str(),
            allowed.join(", ")
        ));
    };
    let mut key = None;
    if field == Field::Tag {
        let tag_key = record
            .get("key")
            .and_then(Value::as_str)
            .map(|k| js::trim(k).to_string())
            .unwrap_or_default();
        if tag_key.is_empty() {
            return Err(format!("{prefix} needs the tag's key."));
        }
        if js::length(&tag_key) > TAG_KEY_MAX_LENGTH {
            return Err(format!(
                "{prefix}: a tag's key is at most {TAG_KEY_MAX_LENGTH} characters."
            ));
        }
        key = Some(tag_key);
    }
    if operator.is_valueless() {
        return Ok(Condition {
            field,
            operator,
            key,
            values: Vec::new(),
        });
    }
    let raw_values = match record.get("values") {
        Some(Value::Array(values)) if !values.is_empty() => values,
        _ => return Err(format!("{prefix} needs at least one value.")),
    };
    if raw_values.len() > MAX_VALUES_PER_CONDITION {
        return Err(format!(
            "{prefix} can have at most {MAX_VALUES_PER_CONDITION} values."
        ));
    }
    let max_length = if field == Field::Tag {
        TAG_VALUE_MAX_LENGTH
    } else {
        RULE_VALUE_MAX_LENGTH
    };
    let mut values: Vec<String> = Vec::new();
    for raw in raw_values {
        let text = match raw {
            Value::String(_) | Value::Number(_) | Value::Bool(_) => {
                js::trim(&js::to_string(raw)).to_string()
            }
            _ => return Err(format!("{prefix} has a value that is not text.")),
        };
        if text.is_empty() && !matches!(field, Field::Region | Field::Resource) {
            return Err(format!("{prefix} has an empty value."));
        }
        if js::length(&text) > max_length {
            return Err(format!(
                "{prefix} has a value longer than {max_length} characters."
            ));
        }
        if field.is_id_field() && !is_id_text(&text) {
            return Err(format!(
                "{prefix} has a value that is not an ID. Pick the {} from the list.",
                field.as_str()
            ));
        }
        if field == Field::Provider
            && !["aws", "azure", "gcp"].contains(&text.to_lowercase().as_str())
        {
            return Err(format!("{prefix}: the cloud is aws, azure or gcp."));
        }
        let kept = if field.is_id_field() || field == Field::Provider {
            text.to_lowercase()
        } else {
            text
        };
        if !values
            .iter()
            .any(|existing| existing.to_lowercase() == kept.to_lowercase())
        {
            values.push(kept);
        }
    }
    Ok(Condition {
        field,
        operator,
        key,
        values,
    })
}

/// The fields a filter's rules read (`getCloudCostRuleFields`).
pub fn rule_fields(rules: &[Rule]) -> BTreeSet<Field> {
    rules
        .iter()
        .flat_map(|rule| rule.conditions.iter().map(|c| c.field))
        .collect()
}

/// The ids a filter's rules name for one field, in lower case (`getCloudCostRuleIds`).
pub fn rule_ids(rules: &[Rule], field: Field) -> Vec<String> {
    let ids: BTreeSet<String> = rules
        .iter()
        .flat_map(|rule| rule.conditions.iter())
        .filter(|condition| condition.field == field)
        .flat_map(|condition| condition.values.iter().map(|v| v.to_lowercase()))
        .collect();
    ids.into_iter().collect()
}

/// What the rules read beyond a cost's own columns (`CloudCostQueryFacts`), apart from the
/// app platforms' environments and apps, which the Rust server does not read yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// Each resource with a fact, by the hash ClickHouse matches it by.
    pub resource_hashes: Vec<String>,
    /// The class of facts of each, 1 first.
    pub resource_classes: Vec<u32>,
    /// Each class's owner teams, comma separated.
    pub class_owners: Vec<String>,
    /// Each class's labels.
    pub class_labels: Vec<Vec<String>>,
    /// Each account's labels, by the account's row id in lower case.
    pub account_labels: BTreeMap<String, Vec<String>>,
    /// Whether a cost of a resource several teams own is split among them.
    pub splits_by_owner: bool,
}

/// `getCloudCostResourceKey`: an Azure ARM id in lower case, any other as its cloud writes it.
pub fn resource_key(provider: &str, provider_resource_id: &str) -> String {
    let id = provider_resource_id.trim();
    if provider.eq_ignore_ascii_case("azure") {
        id.to_lowercase()
    } else {
        id.to_string()
    }
}

/// `hashCloudCostResourceKey`: the first 16 hex digits of the key's MD5, upper case - what
/// `left(hex(MD5(resourceId)), 16)` gives in ClickHouse.
pub fn hash_resource_key(key: &str) -> String {
    let digest = Md5::digest(key.as_bytes());
    let mut hex_digest = hex::encode_upper(digest);
    hex_digest.truncate(16);
    hex_digest
}

/// `readIds` of `array_agg(...)::text[]`: the ids, in lower case.
fn read_ids(ids: Vec<Option<String>>) -> Vec<String> {
    ids.into_iter()
        .flatten()
        .map(|id| id.to_lowercase())
        .filter(|id| !id.is_empty())
        .collect()
}

/// A resource's fact row: its provider, its id at the provider, and the ids it has.
type ResourceFactRow = (Option<String>, Option<String>, Vec<Option<String>>);

/// `byResourceKey`: the ids of each resource, by its key.
fn by_resource_key(rows: Vec<ResourceFactRow>) -> BTreeMap<String, BTreeSet<String>> {
    let mut facts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (provider, provider_resource_id, ids) in rows {
        let key = resource_key(
            provider.as_deref().unwrap_or_default(),
            provider_resource_id.as_deref().unwrap_or_default(),
        );
        if key.is_empty() {
            continue;
        }
        facts.entry(key).or_default().extend(read_ids(ids));
    }
    facts
}

async fn resource_fact_rows(
    pool: &PgPool,
    sql: &'static str,
    project_id: Uuid,
    label_ids: Option<&[String]>,
) -> Result<BTreeMap<String, BTreeSet<String>>, sqlx::Error> {
    let mut query = sqlx::query(sql).bind(project_id);
    if let Some(label_ids) = label_ids {
        query = query.bind(label_ids);
    }
    let rows = query.fetch_all(pool).await?;
    let mut read = Vec::with_capacity(rows.len());
    for row in rows {
        read.push((
            row.try_get::<Option<String>, _>("provider")?,
            row.try_get::<Option<String>, _>("providerResourceId")?,
            row.try_get::<Option<Vec<Option<String>>>, _>("ids")?
                .unwrap_or_default(),
        ));
    }
    Ok(by_resource_key(read))
}

/// `CloudCostAllocationFacts.load`, for the facts the Rust server reads: the teams that own
/// each resource, when a rule asks about owners, and the labels the rules name, of resources
/// and of accounts.
pub async fn load_facts(
    pool: &PgPool,
    project_id: Uuid,
    rules: &[Rule],
) -> Result<Facts, sqlx::Error> {
    let fields = rule_fields(rules);
    let asks_owners = fields.contains(&Field::OwnerTeam);
    let label_ids = if fields.contains(&Field::Label) {
        rule_ids(rules, Field::Label)
    } else {
        Vec::new()
    };
    let owners = if asks_owners {
        resource_fact_rows(
            pool,
            r#"SELECT r."cloudProvider" AS "provider", r."providerResourceId" AS "providerResourceId",
                      array_agg(DISTINCT o."teamId"::text) AS "ids"
                 FROM "CloudResourceOwnerTeam" o
                 JOIN "CloudResource" r ON r."_id" = o."cloudResourceId"
                WHERE o."projectId" = $1
                  AND r."projectId" = $1
                  AND o."deletedAt" IS NULL
                  AND r."deletedAt" IS NULL
                  AND COALESCE(r."providerResourceId", '') <> ''
                GROUP BY r."_id", r."cloudProvider", r."providerResourceId""#,
            project_id,
            None,
        )
        .await?
    } else {
        BTreeMap::new()
    };
    let (resource_labels, account_labels) = if label_ids.is_empty() {
        (BTreeMap::new(), BTreeMap::new())
    } else {
        let resource_labels = resource_fact_rows(
            pool,
            r#"SELECT r."cloudProvider" AS "provider", r."providerResourceId" AS "providerResourceId",
                      array_agg(DISTINCT l."labelId"::text) AS "ids"
                 FROM "CloudResourceLabel" l
                 JOIN "CloudResource" r ON r."_id" = l."cloudResourceId"
                WHERE r."projectId" = $1
                  AND r."deletedAt" IS NULL
                  AND COALESCE(r."providerResourceId", '') <> ''
                  AND l."labelId"::text = ANY($2::text[])
                GROUP BY r."_id", r."cloudProvider", r."providerResourceId""#,
            project_id,
            Some(&label_ids),
        )
        .await?;
        let rows = sqlx::query(
            r#"SELECT a."_id"::text AS "accountId", array_agg(DISTINCT l."labelId"::text) AS "ids"
                 FROM "CloudAccountLabel" l
                 JOIN "CloudAccount" a ON a."_id" = l."cloudAccountId"
                WHERE a."projectId" = $1
                  AND a."deletedAt" IS NULL
                  AND l."labelId"::text = ANY($2::text[])
                GROUP BY a."_id""#,
        )
        .bind(project_id)
        .bind(&label_ids)
        .fetch_all(pool)
        .await?;
        let mut accounts = BTreeMap::new();
        for row in rows {
            let account: String = row.try_get("accountId")?;
            let ids: Option<Vec<Option<String>>> = row.try_get("ids")?;
            accounts.insert(account.to_lowercase(), read_ids(ids.unwrap_or_default()));
        }
        (resource_labels, accounts)
    };
    let mut facts = to_resource_classes(&owners, &resource_labels);
    facts.account_labels = account_labels;
    facts.splits_by_owner = asks_owners;
    Ok(facts)
}

/// `CloudCostAllocationFacts.toResourceClasses`: the resources with a fact, each in the class
/// of the owners and labels it has - one class for every resource alike.
pub fn to_resource_classes(
    owners: &BTreeMap<String, BTreeSet<String>>,
    resource_labels: &BTreeMap<String, BTreeSet<String>>,
) -> Facts {
    let keys: BTreeSet<&String> = owners.keys().chain(resource_labels.keys()).collect();
    let mut class_by_shape: HashMap<String, u32> = HashMap::new();
    let mut facts = Facts::default();
    for key in keys {
        let key_owners: Vec<String> = owners
            .get(key)
            .map(|o| o.iter().cloned().collect())
            .unwrap_or_default();
        let labels: Vec<String> = resource_labels
            .get(key)
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default();
        if key_owners.is_empty() && labels.is_empty() {
            continue;
        }
        let shape = format!("{}|{}", key_owners.join(","), labels.join(","));
        let index = match class_by_shape.get(&shape) {
            Some(index) => *index,
            None => {
                facts.class_owners.push(key_owners.join(","));
                facts.class_labels.push(labels);
                let index = u32::try_from(facts.class_owners.len()).unwrap_or(u32::MAX);
                class_by_shape.insert(shape, index);
                index
            }
        };
        facts.resource_hashes.push(hash_resource_key(key));
        facts.resource_classes.push(index);
    }
    facts
}

fn texts(statement: &mut Statement, values: &[String]) {
    statement.push_text_array_param(values, ParamOptions::hex());
}

fn text(statement: &mut Statement, value: &str) {
    statement.push_text_param(value, ParamOptions::plain());
}

fn lower_all(values: &[String]) -> Vec<String> {
    values.iter().map(|v| v.to_lowercase()).collect()
}

/// `anyOf`: `0` for none.
fn any_of(parts: Vec<Statement>) -> Statement {
    let mut joined = Statement::new();
    if parts.is_empty() {
        joined.push_sql("0");
        return joined;
    }
    joined.push_sql("(");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            joined.push_sql(" OR ");
        }
        joined.push_sql("(").append(part).push_sql(")");
    }
    joined.push_sql(")");
    joined
}

/// `allOf`: `1` for none.
fn all_of(parts: Vec<Statement>) -> Statement {
    let mut joined = Statement::new();
    if parts.is_empty() {
        joined.push_sql("1");
        return joined;
    }
    joined.push_sql("(");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            joined.push_sql(" AND ");
        }
        joined.push_sql("(").append(part).push_sql(")");
    }
    joined.push_sql(")");
    joined
}

fn field_text(condition: &Condition) -> Statement {
    let mut statement = Statement::new();
    match condition.field {
        Field::Account => {
            statement.push_sql("lowerUTF8(toString(cloudAccountId))");
        }
        Field::Provider => {
            statement.push_sql("lowerUTF8(provider)");
        }
        Field::Service => {
            statement.push_sql("lowerUTF8(service)");
        }
        Field::Region => {
            statement.push_sql("lowerUTF8(region)");
        }
        Field::Resource => {
            statement.push_sql("lowerUTF8(resourceId)");
        }
        Field::Tag => {
            statement.push_sql("lowerUTF8(tags[");
            text(&mut statement, condition.key.as_deref().unwrap_or_default());
            statement.push_sql("])");
        }
        Field::OwnerTeam => {
            statement.push_sql("ownerTeam");
        }
        _ => {
            statement.push_sql("''");
        }
    }
    statement
}

fn text_matches_any(condition: &Condition) -> Statement {
    let values = lower_all(&condition.values);
    let field = field_text(condition);
    let mut statement = Statement::new();
    match condition.operator {
        Operator::Is | Operator::IsNot => {
            statement.push_sql("has(");
            texts(&mut statement, &values);
            statement.push_sql(", ").append(&field).push_sql(")");
        }
        Operator::Contains | Operator::DoesNotContain => {
            statement
                .push_sql("multiSearchAnyCaseInsensitiveUTF8(")
                .append(&field)
                .push_sql(", ");
            texts(&mut statement, &values);
            statement.push_sql(")");
        }
        Operator::StartsWith => {
            statement
                .push_sql("arrayExists(v -> startsWith(")
                .append(&field)
                .push_sql(", v), ");
            texts(&mut statement, &values);
            statement.push_sql(")");
        }
        Operator::EndsWith => {
            statement
                .push_sql("arrayExists(v -> endsWith(")
                .append(&field)
                .push_sql(", v), ");
            texts(&mut statement, &values);
            statement.push_sql(")");
        }
        Operator::Exists | Operator::DoesNotExist => {
            statement.push_sql("0");
        }
    }
    statement
}

/// `conditionPredicate`: whether a cost meets one condition.
pub fn condition_predicate(condition: &Condition, facts: &Facts) -> Statement {
    let holds = match condition.field {
        Field::Label => {
            let asked: BTreeSet<String> = lower_all(&condition.values).into_iter().collect();
            let classes: Vec<String> = facts
                .class_labels
                .iter()
                .enumerate()
                .filter(|(_, labels)| labels.iter().any(|label| asked.contains(label)))
                .map(|(index, _)| (index + 1).to_string())
                .collect();
            let accounts: Vec<String> = facts
                .account_labels
                .iter()
                .filter(|(_, labels)| labels.iter().any(|label| asked.contains(label)))
                .map(|(account, _)| account.clone())
                .collect();
            let mut parts = Vec::new();
            if !classes.is_empty() {
                let mut part = Statement::new();
                part.push_sql("has(");
                texts(&mut part, &classes);
                part.push_sql(", toString(factClass))");
                parts.push(part);
            }
            if !accounts.is_empty() {
                let mut part = Statement::new();
                part.push_sql("has(");
                texts(&mut part, &accounts);
                part.push_sql(", lowerUTF8(toString(cloudAccountId)))");
                parts.push(part);
            }
            any_of(parts)
        }
        // The Rust server reads no app platform facts: a filter naming them is refused before
        // it is read (`unsupported_fields`), so these match nothing here.
        Field::Environment | Field::App => any_of(Vec::new()),
        _ if matches!(
            condition.operator,
            Operator::Exists | Operator::DoesNotExist
        ) =>
        {
            let mut statement = Statement::new();
            statement.push_sql("tags[");
            text(&mut statement, condition.key.as_deref().unwrap_or_default());
            statement.push_sql("] != ''");
            statement
        }
        _ => text_matches_any(condition),
    };
    if condition.operator.is_negated() {
        let mut negated = Statement::new();
        negated.push_sql("NOT (").append(&holds).push_sql(")");
        negated
    } else {
        holds
    }
}

/// `rulesPredicate`: whether a cost meets any rule - all of its conditions.
pub fn rules_predicate(rules: &[Rule], facts: &Facts) -> Statement {
    any_of(
        rules
            .iter()
            .map(|rule| {
                if rule.conditions.is_empty() {
                    let mut none = Statement::new();
                    none.push_sql("0");
                    none
                } else {
                    all_of(
                        rule.conditions
                            .iter()
                            .map(|condition| condition_predicate(condition, facts))
                            .collect(),
                    )
                }
            })
            .collect(),
    )
}

/// The fields of a filter the Rust server cannot count costs by yet: the app platforms'
/// environments and apps, whose facts it does not read.
pub fn unsupported_fields(rules: &[Rule]) -> Vec<&'static str> {
    rule_fields(rules)
        .into_iter()
        .filter(|field| matches!(field, Field::Environment | Field::App))
        .map(Field::as_str)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rules_read_as_node_reads_them() -> Result<(), String> {
        let rules = read_rules(Some(&json!([
            {"conditions": [
                {"field": "service", "operator": "is", "values": [" Amazon EC2 ", "amazon ec2", "Amazon S3"]},
                {"field": "tag", "operator": "exists", "key": " team "},
                {"field": "provider", "operator": "isNot", "values": ["AWS"]},
            ]}
        ])))?;
        let conditions = rules
            .first()
            .map(|r| r.conditions.clone())
            .unwrap_or_default();
        assert_eq!(
            conditions.first().map(|c| c.values.clone()),
            Some(vec!["Amazon EC2".to_string(), "Amazon S3".to_string()])
        );
        assert_eq!(
            conditions.get(1).and_then(|c| c.key.clone()),
            Some("team".to_string())
        );
        assert_eq!(
            conditions.get(2).map(|c| c.values.clone()),
            Some(vec!["aws".to_string()])
        );
        assert_eq!(read_rules(None)?, Vec::new());
        Ok(())
    }

    #[test]
    fn a_malformed_rule_is_refused_with_its_problem() {
        assert_eq!(
            read_rules(Some(&json!({"conditions": []}))),
            Err("A cost group's rules must be a list. Send each rule as an object with its conditions.".to_string())
        );
        assert_eq!(
            read_rules(Some(&json!([{"conditions": []}]))),
            Err("Rule 1 has no conditions. Add a condition, or remove the rule.".to_string())
        );
        assert_eq!(
            read_rules(Some(&json!([{"conditions": [{"field": "account", "operator": "is", "values": ["web"]}]}]))),
            Err("Rule 1, condition 1 has a value that is not an ID. Pick the account from the list.".to_string())
        );
        assert_eq!(
            read_rules(Some(&json!([{"conditions": [{"field": "service", "operator": "exists"}]}]))),
            Err("Rule 1, condition 1 cannot use that operator on service. Use one of: is, isNot, contains, doesNotContain, startsWith, endsWith.".to_string())
        );
        assert_eq!(
            read_rules(Some(
                &json!([{"conditions": [{"field": "provider", "operator": "is", "values": ["ibm"]}]}])
            )),
            Err("Rule 1, condition 1: the cloud is aws, azure or gcp.".to_string())
        );
    }

    #[test]
    fn a_resource_hashes_as_clickhouse_hashes_it() {
        // MD5("i-0abc") = 5c1b... upper-cased, first 16 digits.
        let hash = hash_resource_key("i-0abc");
        assert_eq!(hash.len(), 16);
        assert!(hash
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        assert_eq!(
            resource_key("azure", " /Subscriptions/X "),
            "/subscriptions/x"
        );
        assert_eq!(resource_key("aws", " i-0ABC "), "i-0ABC");
    }

    #[test]
    fn resources_alike_share_a_class() {
        let owners = BTreeMap::from([
            ("a".to_string(), BTreeSet::from(["t1".to_string()])),
            ("b".to_string(), BTreeSet::from(["t1".to_string()])),
            (
                "c".to_string(),
                BTreeSet::from(["t1".to_string(), "t2".to_string()]),
            ),
        ]);
        let facts = to_resource_classes(&owners, &BTreeMap::new());
        assert_eq!(facts.resource_classes, vec![1, 1, 2]);
        assert_eq!(
            facts.class_owners,
            vec!["t1".to_string(), "t1,t2".to_string()]
        );
    }

    #[test]
    fn a_filter_naming_an_app_is_one_the_rust_server_cannot_count() -> Result<(), String> {
        let rules = read_rules(Some(&json!([{"conditions": [
            {"field": "app", "operator": "is", "values": ["0b6f3f9e-4d6c-4f43-9a8e-3c2f1d0e9b7a"]}
        ]}])))?;
        assert_eq!(unsupported_fields(&rules), vec!["app"]);
        Ok(())
    }
}
