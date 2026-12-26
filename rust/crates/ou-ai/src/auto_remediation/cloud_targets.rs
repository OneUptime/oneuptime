//! What a change of OneUptime AI may name in a cloud account (Node's `CloudAiTargets`).
//!
//! A change names one resource by its provider's id. Before it is composed, run, approved or
//! undone, that resource has to be in the account's inventory - there, and not archived - so
//! OneUptime AI only changes what OneUptime knows is there, in the account it means. The agent
//! checks that the id is in its own account; this is the server's half.
//!
//! A resource can also be declared as code, as its tags say
//! ([`ou_code_host::declared_code::managed_as_code`]). The next apply undoes a change made there,
//! so OneUptime AI only proposes one, in every mode, and the plan says which code owns the
//! resource. It also only proposes a change where the tags cannot tell.

use ou_code_host::declared_code::managed_as_code;
use ou_resource_policy::cloud_catalog::{parse_cloud_command, CloudProvider};
use ou_resource_policy::{tokenize_resource_command, AiResourceType, ResourceCommandTier};
use serde_json::Value;
use sqlx::{PgExecutor, Row};
use uuid::Uuid;

/// What the model is told with a refusal, for its next try.
pub(crate) const NAME_IT_AS_LISTED: &str =
    "Name the resource by its id exactly as query_cloud_resource lists it.";
/// The most characters of an id that a refusal shows.
const MAX_SHOWN_ID_LENGTH: usize = 256;
/// The most tags of a resource that a listing keeps (`CLOUD_TAGS_MAX`).
const MAX_TAGS_LISTED: usize = 50;
/// Why an Elastic Beanstalk environment can be missing from an account's inventory: a connection
/// set up before the inventory listed them may not read them yet (`BEANSTALK_LISTING_NOTE`).
const BEANSTALK_LISTING_NOTE: &str = "OneUptime lists an account's Elastic Beanstalk environments once its cloud connection may read them (elasticbeanstalk:DescribeEnvironments): run the connection's setup command again to allow it.";

/// A resource as its account's inventory lists it (`CloudChangeTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InventoryResource {
    /// The provider's id of it.
    pub(crate) provider_resource_id: String,
    pub(crate) name: String,
    /// Its tags (labels on Google Cloud), in the order the inventory keeps them, with none for a
    /// value that is no text; none at all when no listing has read them, as for a resource that
    /// OneUptime knows from its metrics alone.
    pub(crate) tags: Option<Vec<(String, Option<String>)>>,
}

/// Which code declares a resource, as far as its tags tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeclaredBy {
    /// This one: `CloudFormation stack "web"`, "Terraform".
    Code(String),
    /// None.
    NoCode,
    /// It cannot be told: not all its tags are known.
    Unknown,
}

impl InventoryResource {
    pub(crate) fn declared_by(&self) -> DeclaredBy {
        let Some(tags) = &self.tags else {
            return DeclaredBy::Unknown;
        };
        let named = tags.iter();
        let named = named.map(|(key, value)| (key, value.as_deref().unwrap_or_default()));
        match managed_as_code(named) {
            Some(code) => DeclaredBy::Code(code),
            None if tags.len() >= MAX_TAGS_LISTED => DeclaredBy::Unknown,
            None => DeclaredBy::NoCode,
        }
    }
}

/// Whether a command may change what it names (`CloudChangeTargetCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChangeCheck {
    /// It changes no cloud account.
    NoChange,
    /// It changes this resource, which the inventory lists.
    Listed(InventoryResource),
    /// It may not run: why, for a person to read.
    Refused(String),
}

/// What the inventory of an account says of a resource.
enum Inventory {
    /// The project has no such account.
    NoAccount,
    /// It does not list the resource, or lists it as archived.
    NotListed,
    Listed(InventoryResource),
}

/// The resource `provider_resource_id` in the inventory of the account `cloud_account_id`, or
/// none when it is not listed there, or archived (`findChangeTarget`).
pub(crate) async fn find(
    executor: impl PgExecutor<'_>,
    project_id: Uuid,
    cloud: CloudProvider,
    cloud_account_id: Uuid,
    provider_resource_id: &str,
) -> Result<Option<InventoryResource>, sqlx::Error> {
    let said = look_up(
        executor,
        project_id,
        cloud,
        cloud_account_id,
        provider_resource_id,
    )
    .await?;
    Ok(match said {
        Inventory::Listed(resource) => Some(resource),
        Inventory::NotListed | Inventory::NoAccount => None,
    })
}

/// Azure's ids are compared without case, the others exactly.
async fn look_up(
    executor: impl PgExecutor<'_>,
    project_id: Uuid,
    cloud: CloudProvider,
    cloud_account_id: Uuid,
    provider_resource_id: &str,
) -> Result<Inventory, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT r."name", r."providerResourceId",
                  CASE WHEN jsonb_typeof(r."cloudTags") = 'object' THEN COALESCE(
                      (SELECT jsonb_agg(jsonb_build_array(t.key,
                                  CASE WHEN jsonb_typeof(t.value) = 'string' THEN t.value END))
                         FROM jsonb_each(r."cloudTags") AS t),
                      '[]'::jsonb) END AS "tags"
           FROM "CloudAccount" a
           LEFT JOIN "CloudResource" r
              ON r."projectId" = a."projectId" AND r."cloudProvider" = a."provider"
             AND lower(r."cloudAccountId") = lower(a."accountId") AND a."accountId" <> ''
             AND lower(r."providerResourceId") = lower($4)
             AND ($5 OR r."providerResourceId" = $4)
             AND r."isArchived" = FALSE AND r."deletedAt" IS NULL
           WHERE a."_id" = $1 AND a."projectId" = $2 AND a."provider" = $3
             AND a."deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud_account_id)
    .bind(project_id)
    .bind(cloud.key())
    .bind(provider_resource_id)
    .bind(cloud == CloudProvider::Azure)
    .fetch_optional(executor)
    .await?;
    let Some(row) = row else {
        return Ok(Inventory::NoAccount);
    };
    let Some(provider_resource_id) = row.try_get("providerResourceId")? else {
        return Ok(Inventory::NotListed);
    };
    let tags: Option<Value> = row.try_get("tags")?;
    let tag_of = |pair: &Value| {
        let key = pair.get(0)?.as_str()?;
        let value = pair.get(1).and_then(Value::as_str);
        Some((key.to_string(), value.map(str::to_string)))
    };
    let tags = tags.as_ref().and_then(Value::as_array);
    Ok(Inventory::Listed(InventoryResource {
        provider_resource_id,
        name: row.try_get("name")?,
        tags: tags.map(|pairs| pairs.iter().filter_map(tag_of).collect()),
    }))
}

/// Whether `command`, for the resource `resource_id` of type `kind`, may change what it names
/// (`CloudAiTargets.checkChange`). A read may name anything; a dry run is asked about as the
/// change it checks. Whoever asks takes an inventory that cannot be read for a no.
pub(crate) async fn check_change(
    executor: impl PgExecutor<'_>,
    project_id: Uuid,
    kind: AiResourceType,
    resource_id: Uuid,
    command: &str,
) -> Result<ChangeCheck, sqlx::Error> {
    let Some(cloud) = CloudProvider::of(kind) else {
        return Ok(ChangeCheck::NoChange);
    };
    let argv = tokenize_resource_command(command).ok();
    let parsed = argv.and_then(|argv| parse_cloud_command(cloud, &argv).ok());
    let change = parsed.as_ref();
    let change = change.map(|parsed| parsed.dry_run_of.as_deref().unwrap_or(parsed));
    if change.is_some_and(|change| change.kind_spec.tier == ResourceCommandTier::Read) {
        return Ok(ChangeCheck::NoChange);
    }
    let Some(named) = change.and_then(|change| change.resource.as_ref()) else {
        return Ok(ChangeCheck::Refused(
            "The change names no resource of this account, so it cannot run.".to_string(),
        ));
    };
    match look_up(executor, project_id, cloud, resource_id, &named.id).await? {
        Inventory::Listed(resource) => return Ok(ChangeCheck::Listed(resource)),
        Inventory::NoAccount => {
            return Ok(ChangeCheck::Refused(format!(
                "This {} no longer exists in this project, so OneUptime AI may not change it.",
                kind.info().sentence_name
            )));
        }
        Inventory::NotListed => {}
    }
    let id: String = named.id.chars().take(MAX_SHOWN_ID_LENGTH).collect();
    let mut why = format!(
        "The resource {id} is not in this {} account's inventory, so OneUptime AI may not change it. One created since the last listing is listed within 30 minutes.",
        cloud.name()
    );
    if named.kind == Some("beanstalk-environment") {
        why.push(' ');
        why.push_str(BEANSTALK_LISTING_NOTE);
    }
    Ok(ChangeCheck::Refused(why))
}

#[cfg(test)]
#[path = "cloud_targets_tests.rs"]
pub(crate) mod tests;
