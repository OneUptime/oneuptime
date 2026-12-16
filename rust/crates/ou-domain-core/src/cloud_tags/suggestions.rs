//! What a resource without a required tag lacks, and what to put there (Node's
//! `CloudTagSuggestions`): the findings of its tags against its account's required tags, each
//! with the value OneUptime suggests from what it knows of the resource and the command that
//! applies it in its cloud. Shared by Cloud > Tags and the watcher, so a page and an email
//! suggest the same value.
//!
//! What a suggestion is read from, for a batch of resources at once: its owner teams, by name;
//! its environment - the App Platforms environment an app runs as it is part of, else, for a
//! VM, the deployment environment the host it is reports; and the resources beside it in the
//! same account - the same CloudFormation stack, the same Azure resource group, the same name
//! before its number - a few hundred of each at most. Every read is as OneUptime, for resources
//! the caller already read.

use super::hosts::{hosts_of_vms, is_vm_type, VmFacts};
use super::rules::{
    evaluate, name_prefix, read_tags, suggest_value, tag_command, NeighbourGroup,
    NeighbourRelation, Problem, Rule, Suggestion, SuggestionSource, TagCommandInput, TagFinding,
    Tags,
};
use crate::cloud_savings::plan::{is_declared_code, managed_as_code};
use ou_model_hooks::js;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The resources beside one read per group at most.
const NEIGHBOURS_PER_GROUP: i64 = 200;

/// The most rows one read by ids returns (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// The tag a CloudFormation stack writes on everything it makes.
pub const CLOUDFORMATION_STACK_TAG: &str = "aws:cloudformation:stack-name";

/// The columns a subject is read from (`CLOUD_TAG_SUBJECT_SELECT`), of `r."CloudResource"`.
pub const SUBJECT_COLUMNS: &str = r#"r."_id", r."name", r."cloudProvider", r."cloudResourceType", r."cloudAccountId", r."cloudRegion", r."cloudResourceGroup", r."providerResourceId", r."cloudTags", r."telemetryAttributes", r."cloudProperties", r."isArchived", r."createdAt""#;

/// A resource as the suggestions read it (`CloudTagSubject`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Subject {
    /// Its `CloudResource` row.
    pub id: Uuid,
    /// Its name, trimmed.
    pub name: String,
    /// Its cloud.
    pub provider: String,
    /// Its type.
    pub resource_type: String,
    /// Its account's id in its cloud, trimmed.
    pub account_id: String,
    /// Its Region, trimmed.
    pub region: String,
    /// Its Azure resource group, trimmed.
    pub resource_group: String,
    /// Its id in its cloud, trimmed.
    pub provider_resource_id: String,
    /// Its tags.
    pub tags: Tags,
    /// Its telemetry attributes.
    pub telemetry_attributes: Option<Value>,
    /// Its inventory's properties.
    pub properties: Option<Value>,
    /// Whether it is archived.
    pub is_archived: bool,
    /// When it was first listed.
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
}

fn trimmed(row: &PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .map(|text| js::trim(&text).to_string())
        .unwrap_or_default())
}

impl Subject {
    /// `toCloudTagSubject`: a row read with [`SUBJECT_COLUMNS`].
    pub fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let tags: Option<Value> = row.try_get("cloudTags")?;
        Ok(Self {
            id: row.try_get("_id")?,
            name: trimmed(row, "name")?,
            provider: row
                .try_get::<Option<String>, _>("cloudProvider")?
                .unwrap_or_default(),
            resource_type: row
                .try_get::<Option<String>, _>("cloudResourceType")?
                .unwrap_or_default(),
            account_id: trimmed(row, "cloudAccountId")?,
            region: trimmed(row, "cloudRegion")?,
            resource_group: trimmed(row, "cloudResourceGroup")?,
            provider_resource_id: trimmed(row, "providerResourceId")?,
            tags: read_tags(tags.as_ref()),
            telemetry_attributes: row.try_get("telemetryAttributes")?,
            properties: row.try_get("cloudProperties")?,
            is_archived: row
                .try_get::<Option<bool>, _>("isArchived")?
                .unwrap_or(false),
            created_at: row.try_get("createdAt")?,
        })
    }

    /// `toCloudVmFacts`.
    pub fn vm(&self) -> VmFacts {
        VmFacts {
            id: self.id.to_string(),
            provider: self.provider.clone(),
            resource_type: self.resource_type.clone(),
            account_id: self.account_id.clone(),
            region: self.region.clone(),
            provider_resource_id: self.provider_resource_id.clone(),
            telemetry_attributes: self.telemetry_attributes.clone(),
            properties: self.properties.clone(),
            is_archived: self.is_archived,
        }
    }
}

/// The project's resources of these ids, as OneUptime reads them.
pub async fn subjects_by_ids(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Subject>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        r#"SELECT {SUBJECT_COLUMNS} FROM "CloudResource" r
           WHERE r."projectId" = $1 AND r."_id" = ANY($2) AND r."deletedAt" IS NULL
           LIMIT $3"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(ids)
        .bind(LIMIT_MAX)
        .fetch_all(pool)
        .await?;
    rows.iter().map(Subject::from_row).collect()
}

/// `getCloudTagDeclaredCode`: the code that declares a resource, from its tags
/// (`CloudFormation stack "web"`, "Terraform", "Pulumi"), when it is code a tag belongs in.
pub fn declared_code(tags: &Tags) -> Option<String> {
    let as_values: Map<String, Value> = tags
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    managed_as_code(Some(&as_values)).filter(|managed| is_declared_code(managed))
}

/// One required tag a resource lacks, as the page draws it and a finding keeps it
/// (`CloudTagMissingJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Missing {
    /// The required key.
    pub key: String,
    /// What is wrong.
    pub problem: Problem,
    /// What it carries instead, when the value is not allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The value OneUptime suggests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
    /// The command that applies the suggested value in its cloud.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

fn text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

/// `readSuggestion`.
fn read_suggestion(value: Option<&Value>) -> Option<Suggestion> {
    let data = value?.as_object()?;
    let source = SuggestionSource::parse(text(data.get("source")))?;
    let key = text(data.get("key"));
    let suggested = text(data.get("value"));
    if key.is_empty() || suggested.is_empty() {
        return None;
    }
    let detail = text(data.get("detail"));
    let count = data
        .get("count")
        .and_then(Value::as_f64)
        .filter(|count| *count > 0.0);
    Some(Suggestion {
        key: key.to_string(),
        value: suggested.to_string(),
        source,
        detail: (!detail.is_empty()).then(|| detail.to_string()),
        // A count is a whole number of resources; one written otherwise is kept as near.
        count: count.map(|count| count as u64),
    })
}

/// `readCloudTagMissing`: one kept entry read back with care; `None` when it is no entry.
pub fn read_missing(value: &Value) -> Option<Missing> {
    let data = value.as_object()?;
    let key = text(data.get("key"));
    let problem = Problem::parse(text(data.get("problem")))?;
    if key.is_empty() {
        return None;
    }
    let carried = text(data.get("value"));
    let command = text(data.get("command"));
    Some(Missing {
        key: key.to_string(),
        problem,
        value: (!carried.is_empty()).then(|| carried.to_string()),
        suggestion: read_suggestion(data.get("suggestion")),
        command: (!command.is_empty()).then(|| command.to_string()),
    })
}

/// A finding's kept `missingTags`, each entry read back with care.
pub fn read_missing_list(value: Option<&Value>) -> Vec<Missing> {
    match value {
        Some(Value::Array(entries)) => entries.iter().filter_map(read_missing).collect(),
        _ => Vec::new(),
    }
}

/// What one resource lacks, with what to put there (`CloudTagSubjectFindings`).
#[derive(Debug, Clone, PartialEq)]
pub struct SubjectFindings {
    /// The resource.
    pub subject: Subject,
    /// What its tags lack.
    pub findings: Vec<TagFinding>,
    /// The same, as the page draws it: with a suggestion and a command.
    pub missing: Vec<Missing>,
    /// The code that declares it, when its tags say.
    pub declared_code: Option<String>,
}

impl SubjectFindings {
    /// `missing` as a finding keeps it.
    pub fn missing_json(&self) -> Value {
        serde_json::to_value(&self.missing).unwrap_or(Value::Array(Vec::new()))
    }
}

/// `readOwnerTeams`: each resource's owner teams' names, by its row.
async fn read_owner_teams(
    pool: &PgPool,
    project_id: Uuid,
    resource_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<String>>, sqlx::Error> {
    let mut teams: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
    if resource_ids.is_empty() {
        return Ok(teams);
    }
    let rows = sqlx::query(
        r#"SELECT o."cloudResourceId", t."name"
           FROM "CloudResourceOwnerTeam" o
           JOIN "Team" t ON t."_id" = o."teamId" AND t."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."cloudResourceId" = ANY($2) AND o."deletedAt" IS NULL
           ORDER BY o."createdAt" ASC, o."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(resource_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(id) = row.try_get::<Option<Uuid>, _>("cloudResourceId")? else {
            continue;
        };
        let name = trimmed(&row, "name")?;
        if name.is_empty() {
            continue;
        }
        let names = teams.entry(id).or_default();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(teams)
}

/// `readEnvironments`: each resource's environment, by its row - the App Platforms
/// environment of an app that runs as it, else, a VM, the deployment environment its host
/// reports.
async fn read_environments(
    pool: &PgPool,
    project_id: Uuid,
    subjects: &[&Subject],
) -> Result<BTreeMap<Uuid, String>, sqlx::Error> {
    let mut environments: BTreeMap<Uuid, String> = BTreeMap::new();
    if subjects.is_empty() {
        return Ok(environments);
    }
    let ids: Vec<Uuid> = subjects.iter().map(|subject| subject.id).collect();
    let rows = sqlx::query(
        r#"SELECT a."platformCloudResourceId", e."name"
           FROM "CloudApp" a
           JOIN "CloudResource" e ON e."_id" = a."cloudResourceId" AND e."deletedAt" IS NULL
           WHERE a."projectId" = $1 AND a."platformCloudResourceId" = ANY($2) AND a."deletedAt" IS NULL
           ORDER BY a."createdAt" ASC, a."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(id) = row.try_get::<Option<Uuid>, _>("platformCloudResourceId")? else {
            continue;
        };
        let name = trimmed(&row, "name")?;
        if !name.is_empty() {
            environments.entry(id).or_insert(name);
        }
    }
    let vms: Vec<VmFacts> = subjects
        .iter()
        .filter(|subject| {
            !environments.contains_key(&subject.id)
                && is_vm_type(&subject.provider, &subject.resource_type)
        })
        .map(|subject| subject.vm())
        .collect();
    if vms.is_empty() {
        return Ok(environments);
    }
    let hosts = hosts_of_vms(pool, project_id, &vms).await?;
    let host_ids: Vec<Uuid> = hosts
        .values()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if host_ids.is_empty() {
        return Ok(environments);
    }
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "deploymentEnvironment" FROM "Host"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&host_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let mut by_host: BTreeMap<String, String> = BTreeMap::new();
    for row in rows {
        let environment = trimmed(&row, "deploymentEnvironment")?;
        if !environment.is_empty() {
            by_host.insert(row.try_get("id")?, environment);
        }
    }
    for (vm_id, host_id) in hosts {
        if let (Ok(vm_id), Some(environment)) = (Uuid::parse_str(&vm_id), by_host.get(&host_id)) {
            environments.insert(vm_id, environment.clone());
        }
    }
    Ok(environments)
}

/// `escapeLikePattern`: LIKE's own characters matched as themselves.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// The neighbours' rows of a group: `(id, name, tags)`.
async fn neighbour_rows(
    pool: &PgPool,
    project_id: Uuid,
    subject: &Subject,
    group_condition: &str,
    group_value: GroupValue<'_>,
) -> Result<Vec<(Uuid, String, Tags)>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id", "name", "cloudTags" FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudProvider" = $2 AND LOWER("cloudAccountId") = $3
             AND "isArchived" = FALSE AND "deletedAt" IS NULL AND {group_condition}
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $4"#
    );
    let query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(&subject.provider)
        .bind(js::trim(&subject.account_id).to_lowercase())
        .bind(NEIGHBOURS_PER_GROUP);
    let query = match group_value {
        GroupValue::Text(text) => query.bind(text),
        GroupValue::Ids(ids) => query.bind(ids),
    };
    let rows = query.fetch_all(pool).await?;
    let mut neighbours = Vec::with_capacity(rows.len());
    for row in rows {
        let tags: Option<Value> = row.try_get("cloudTags")?;
        neighbours.push((
            row.try_get("_id")?,
            row.try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            read_tags(tags.as_ref()),
        ));
    }
    Ok(neighbours)
}

/// What a group's own condition is bound to.
#[derive(Debug, Clone, Copy)]
enum GroupValue<'a> {
    Text(&'a str),
    Ids(&'a [Uuid]),
}

/// `readNeighbours`: the groups a resource's neighbours are read in - its stack, its resource
/// group and its name's prefix, in its account.
async fn read_neighbours(
    pool: &PgPool,
    project_id: Uuid,
    subject: &Subject,
) -> Result<Vec<NeighbourGroup>, sqlx::Error> {
    let mut groups = Vec::new();
    if subject.account_id.is_empty() {
        return Ok(groups);
    }
    let mut push = |relation: NeighbourRelation,
                    name: &str,
                    rows: Vec<(Uuid, String, Tags)>,
                    is_neighbour: &dyn Fn(&str) -> bool| {
        let tags: Vec<Tags> = rows
            .into_iter()
            .filter(|(id, row_name, _)| *id != subject.id && is_neighbour(row_name))
            .map(|(_, _, tags)| tags)
            .collect();
        if !tags.is_empty() {
            groups.push(NeighbourGroup {
                relation,
                name: name.to_string(),
                tags,
            });
        }
    };
    let stack = subject
        .tags
        .get(CLOUDFORMATION_STACK_TAG)
        .map(|stack| js::trim(stack).to_string())
        .unwrap_or_default();
    if !stack.is_empty() {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "CloudResource"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "cloudTags"->>'aws:cloudformation:stack-name' = $2
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&stack)
        .bind(NEIGHBOURS_PER_GROUP)
        .fetch_all(pool)
        .await?;
        if ids.len() > 1 {
            let rows = neighbour_rows(
                pool,
                project_id,
                subject,
                r#""_id" = ANY($5)"#,
                GroupValue::Ids(&ids),
            )
            .await?;
            push(NeighbourRelation::Stack, &stack, rows, &|_| true);
        }
    }
    if !subject.resource_group.is_empty() {
        let group = js::trim(&subject.resource_group).to_lowercase();
        let rows = neighbour_rows(
            pool,
            project_id,
            subject,
            r#"LOWER("cloudResourceGroup") = $5"#,
            GroupValue::Text(&group),
        )
        .await?;
        push(
            NeighbourRelation::ResourceGroup,
            &subject.resource_group,
            rows,
            &|_| true,
        );
    }
    if let Some(prefix) = name_prefix(&subject.name) {
        let like = format!("{}%", escape_like(js::trim(&prefix)));
        let rows = neighbour_rows(
            pool,
            project_id,
            subject,
            r#"LOWER("name") LIKE $5"#,
            GroupValue::Text(&like),
        )
        .await?;
        // "web" starts "webserver" too: only a name with the same prefix is one.
        push(NeighbourRelation::NamePrefix, &prefix, rows, &|name| {
            name_prefix(name).as_deref() == Some(prefix.as_str())
        });
    }
    Ok(groups)
}

/// `findMissing`: what each resource lacks of its required tags, with the value to put there
/// and how; only the resources that lack one are returned.
pub async fn find_missing(
    pool: &PgPool,
    project_id: Uuid,
    subjects: Vec<Subject>,
    rules_of: impl Fn(&Subject) -> Vec<Rule>,
) -> Result<Vec<SubjectFindings>, sqlx::Error> {
    let mut lacking: Vec<(Subject, Vec<Rule>, Vec<TagFinding>)> = Vec::new();
    for subject in subjects {
        let rules = rules_of(&subject);
        let findings = evaluate(&subject.tags, &rules);
        if !findings.is_empty() {
            lacking.push((subject, rules, findings));
        }
    }
    if lacking.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = lacking.iter().map(|(subject, _, _)| subject.id).collect();
    let owner_teams = read_owner_teams(pool, project_id, &ids).await?;
    let subjects: Vec<&Subject> = lacking.iter().map(|(subject, _, _)| subject).collect();
    let environments = read_environments(pool, project_id, &subjects).await?;
    let mut results = Vec::with_capacity(lacking.len());
    for (subject, rules, findings) in lacking {
        // Neighbours are read only when a finding needs them.
        let mut neighbours: Option<Vec<NeighbourGroup>> = None;
        let mut missing = Vec::with_capacity(findings.len());
        for finding in &findings {
            let rule = rules.iter().find(|rule| rule.key == finding.key);
            let mut suggestion = None;
            if let Some(rule) = rule {
                let provider = Some(subject.provider.as_str());
                let teams = owner_teams.get(&subject.id).cloned().unwrap_or_default();
                let environment = environments.get(&subject.id).map(String::as_str);
                suggestion = suggest_value(rule, provider, &teams, environment, &[]);
                if suggestion.is_none() {
                    if neighbours.is_none() {
                        neighbours = Some(read_neighbours(pool, project_id, &subject).await?);
                    }
                    suggestion = suggest_value(
                        rule,
                        provider,
                        &[],
                        None,
                        neighbours.as_deref().unwrap_or_default(),
                    );
                }
            }
            let command = suggestion.as_ref().and_then(|suggestion| {
                tag_command(&TagCommandInput {
                    provider: &subject.provider,
                    resource_type: &subject.resource_type,
                    provider_resource_id: &subject.provider_resource_id,
                    account_id: &subject.account_id,
                    region: &subject.region,
                    // The key as the resource spells it, when it carries one.
                    key: finding.found_key.as_deref().unwrap_or(&finding.key),
                    value: &suggestion.value,
                })
            });
            missing.push(Missing {
                key: finding.key.clone(),
                problem: finding.problem,
                value: finding.value.clone().filter(|value| !value.is_empty()),
                suggestion,
                command,
            });
        }
        let declared = declared_code(&subject.tags);
        results.push(SubjectFindings {
            subject,
            findings,
            missing,
            declared_code: declared,
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_kept_entry_is_read_back_with_care() {
        let kept = json!([
            {"key": "team", "problem": "missing", "suggestion": {"key": "team", "value": "payments", "source": "owner-team", "detail": "Payments", "count": 0}, "command": "aws x"},
            {"key": "env", "problem": "not-allowed", "value": "qa"},
            {"key": "", "problem": "missing"},
            {"key": "x", "problem": "unknown"},
            {"key": "y", "problem": "missing", "suggestion": {"key": "y", "value": "", "source": "neighbours"}},
            "not an entry",
        ]);
        let missing = read_missing_list(Some(&kept));
        assert_eq!(missing.len(), 3);
        assert_eq!(
            missing
                .first()
                .and_then(|m| m.suggestion.as_ref())
                .map(|s| (s.source, s.count)),
            Some((SuggestionSource::OwnerTeam, None))
        );
        assert_eq!(missing.get(1).and_then(|m| m.value.as_deref()), Some("qa"));
        assert_eq!(missing.get(2).and_then(|m| m.suggestion.as_ref()), None);
        let written = serde_json::to_value(&missing).unwrap_or_default();
        assert_eq!(
            written.get(1),
            Some(&json!({"key": "env", "problem": "not-allowed", "value": "qa"}))
        );
    }

    #[test]
    fn the_code_that_declares_a_resource_is_where_its_tags_belong() {
        let tags: Tags = [(
            "aws:cloudformation:stack-name".to_string(),
            "web".to_string(),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            declared_code(&tags).as_deref(),
            Some("CloudFormation stack \"web\"")
        );
        let tags: Tags = [("managed-by".to_string(), "Ansible".to_string())]
            .into_iter()
            .collect();
        assert_eq!(declared_code(&tags), None);
        assert_eq!(escape_like("50%_a\\"), "50\\%\\_a\\\\");
    }
}
