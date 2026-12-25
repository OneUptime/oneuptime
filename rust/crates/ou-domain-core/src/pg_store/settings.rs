//! Stored files, custom fields, a project's own domains, ACME challenges and
//! what GitHub tells the server, in the tables Node keeps them in: `File`;
//! the custom field definition tables and the `customFields` of the records
//! holding their values; `Domain`; `AcmeChallenge`; and the GitHub App
//! installation a `Project` and a `CodeRepository` hold. (A custom domain's
//! row is [`crate::custom_domain_certificates::domains`]'.)
//!
//! What Node decides per request, as the person asking, no row says, so the
//! store says the least it can: whether a record that person may read shows
//! a private image (Node reads every record showing it as them,
//! `ShownImageAccess`) reads as no record, and who may read a record's
//! custom field files (Node reads the record as them) as nobody, so only a
//! master admin downloads one. A GitHub connection someone started Node
//! keeps in its cache, bound to their browser (`WorkspaceOAuthState`); this
//! store keeps it in this server's memory, so it is finished on the server
//! that started it.

use super::{
    failed, flag, id_of, nonempty, required_id, text, uuid_text, PgCoreStore,
    GITHUB_CONNECT_STATE_KEY_PREFIX, STORE_UNAVAILABLE_MESSAGE, SYSTEM_ACTOR,
};
use crate::shown_image_access;
use crate::state::{
    AcmeChallengeRecord, CustomFieldCopier, CustomFieldDefinitionEntry, CustomFieldOptionCount,
    CustomFieldRecordEntry, DomainRecord, GitHubCodeRepositoryRecord, GitHubConnectStateRecord,
    GitHubInstallationRepository, SettingsStore, StoredFileRecord,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::Utc;
use ou_config::each_once;
use ou_db_pg::{list_order_spec, InteractionProps};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

/// Each kind of record a custom field file's address names (Node's
/// `CUSTOM_FIELD_RECORD_KINDS`): its route name, the table its records are
/// kept in, and the table its fields are defined in.
const RECORD_KINDS: [(&str, &str, &str); 14] = [
    ("incident", "Incident", "IncidentCustomField"),
    (
        "incident-template",
        "IncidentTemplate",
        "IncidentCustomField",
    ),
    ("alert", "Alert", "AlertCustomField"),
    ("monitor", "Monitor", "MonitorCustomField"),
    ("monitor-template", "MonitorTemplate", "MonitorCustomField"),
    (
        "scheduled-maintenance",
        "ScheduledMaintenance",
        "ScheduledMaintenanceCustomField",
    ),
    (
        "scheduled-maintenance-template",
        "ScheduledMaintenanceTemplate",
        "ScheduledMaintenanceCustomField",
    ),
    ("status-page", "StatusPage", "StatusPageCustomField"),
    (
        "on-call-duty-policy",
        "OnCallDutyPolicy",
        "OnCallDutyPolicyCustomField",
    ),
    ("team", "Team", "TeamCustomField"),
    ("team-member", "ProjectUserProfile", "TeamMemberCustomField"),
    (
        "inventory-item",
        "InventoryItem",
        "InventoryItemCustomField",
    ),
    ("security-case", "SecurityCase", "SecurityCaseCustomField"),
    ("service", "Service", "ServiceCustomField"),
];

/// Each custom field definition table by the path of its API, with the
/// table of the records whose values its option editor counts (Node's
/// custom field value stores: `getRecordService`).
const DEFINITION_TABLES: [(&str, &str, &str); 11] = [
    ("/incident-custom-field", "IncidentCustomField", "Incident"),
    ("/alert-custom-field", "AlertCustomField", "Alert"),
    (
        "/scheduled-maintenance-custom-field",
        "ScheduledMaintenanceCustomField",
        "ScheduledMaintenance",
    ),
    ("/monitor-custom-field", "MonitorCustomField", "Monitor"),
    (
        "/status-page-custom-field",
        "StatusPageCustomField",
        "StatusPage",
    ),
    (
        "/on-call-duty-policy-custom-field",
        "OnCallDutyPolicyCustomField",
        "OnCallDutyPolicy",
    ),
    ("/team-custom-field", "TeamCustomField", "Team"),
    (
        "/team-member-custom-field",
        "TeamMemberCustomField",
        "ProjectUserProfile",
    ),
    (
        "/inventory-item-custom-field",
        "InventoryItemCustomField",
        "InventoryItem",
    ),
    (
        "/security-case-custom-field",
        "SecurityCaseCustomField",
        "SecurityCase",
    ),
    ("/service-custom-field", "ServiceCustomField", "Service"),
];

/// The fields whose values other resources' fields copy (Node's
/// `CustomFieldMappingRegistry`): a monitor's, copied by the alerts,
/// incidents and scheduled maintenance events made from the monitor, each
/// named by its resource.
const MAPPING_SOURCE: &str = "MonitorCustomField";
const MAPPING_TARGETS: [(&str, &str); 3] = [
    ("Alert", "AlertCustomField"),
    ("Incident", "IncidentCustomField"),
    ("Scheduled Maintenance", "ScheduledMaintenanceCustomField"),
];

/// How many different values of a field the option editor counts (Node's
/// `MAX_COUNTED_CUSTOM_FIELD_VALUES`), and how many copying fields of a
/// resource it names (`LIMIT_PER_PROJECT`).
const COUNTED_VALUES: i64 = 1000;
const LISTED_COPIERS: i64 = 10_000;

/// How many GitHub connections this server keeps started at once: when
/// full, the one that runs out soonest gives way.
const STARTED_GITHUB_CONNECTIONS: usize = 10_000;

/// A stored file's columns, bytes and all.
const FILE_COLUMNS: &str = r#"SELECT "_id", "projectId", "createdByUserId", "imageAccessToken",
    "isPublic", "name", "fileType", "file" FROM "File" WHERE "deletedAt" IS NULL AND "#;

/// How many of a project's records hold each value of a field, the most
/// held first: Node's `countCustomFieldOptionValues`, word for word but for
/// the table, which is one of `DEFINITION_TABLES`' own.
const COUNT_VALUES: &str = r#"SELECT "held"."value" AS "value", COUNT(*)::int AS "count"
  FROM (
    SELECT DISTINCT
      "record"."_id" AS "recordId",
      CASE
        WHEN jsonb_typeof(("record"."customFields" -> $2::text)) = 'array'
          THEN "element"."entry" #>> '{}'
        ELSE ("record"."customFields" -> $2::text) #>> '{}'
      END AS "value"
    FROM "{table}" AS "record"
    LEFT JOIN LATERAL jsonb_array_elements(
      CASE WHEN jsonb_typeof(("record"."customFields" -> $2::text)) = 'array'
        THEN ("record"."customFields" -> $2::text) ELSE '[]'::jsonb END
    ) AS "element"("entry") ON TRUE
    WHERE "record"."projectId" = $1
      AND "record"."deletedAt" IS NULL
      AND jsonb_typeof("record"."customFields") = 'object'
      AND jsonb_typeof(("record"."customFields" -> $2::text))
        IN ('string', 'number', 'boolean', 'array')
      AND (
        "element"."entry" IS NULL
        OR jsonb_typeof("element"."entry") IN ('string', 'number', 'boolean')
      )
  ) AS "held"
  WHERE "held"."value" IS NOT NULL AND "held"."value" <> ''
  GROUP BY "held"."value"
  ORDER BY COUNT(*) DESC, "held"."value" ASC
  LIMIT $3"#;

/// A project's domain written as given, a new one with Node's slug; nothing
/// when nothing changed.
const UPSERT_DOMAIN: &str = r#"
    INSERT INTO "Domain" AS d ("_id", "projectId", "domain", "domainVerificationText",
      "isVerified", "slug", "createdByActorType", "version", "createdAt", "updatedAt")
    VALUES ($1, $2, $3, $4, $5, $6, $7, 1, now(), now())
    ON CONFLICT ("_id") DO UPDATE SET "domain" = EXCLUDED."domain",
      "domainVerificationText" = EXCLUDED."domainVerificationText",
      "isVerified" = EXCLUDED."isVerified", "version" = d."version" + 1, "updatedAt" = now()
    WHERE (d."domain", d."domainVerificationText", d."isVerified")
      IS DISTINCT FROM (EXCLUDED."domain", EXCLUDED."domainVerificationText",
      EXCLUDED."isVerified")"#;

/// `text` as Node's `ObjectID.isValidUUID` takes an ID a value holds: the
/// hyphenated form only, trimmed and lowercased.
fn node_uuid(text: &str) -> Option<String> {
    let id = text.trim().to_ascii_lowercase();
    let shaped = id.len() == 36
        && id.char_indices().all(|(at, c)| {
            if matches!(at, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        });
    shaped.then_some(id)
}

/// The files a record's file fields hold, each once, in order (Node's
/// `readCustomFieldFiles` of each field's value): an entry is a file only
/// as an object with the file's ID and a name.
fn held_files(custom_fields: &Value, file_fields: &[String]) -> Vec<String> {
    let mut held: Vec<String> = Vec::new();
    for field in file_fields {
        let entries: Vec<&Value> = match custom_fields.get(field) {
            Some(Value::Array(entries)) => entries.iter().collect(),
            Some(value) => vec![value],
            None => Vec::new(),
        };
        for entry in entries {
            let Some(object) = entry.as_object() else {
                continue;
            };
            if !object.get("name").is_some_and(Value::is_string) {
                continue;
            }
            let Some(file) = object
                .get("fileId")
                .and_then(Value::as_str)
                .and_then(node_uuid)
            else {
                continue;
            };
            held.push(file);
        }
    }
    each_once(held)
}

/// A stored file as its row holds it; whether a record shows it to anyone
/// is Node's to decide as each person asks (see the top of this file).
fn stored_file(row: &PgRow) -> Result<StoredFileRecord, sqlx::Error> {
    Ok(StoredFileRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: uuid_text(row, "projectId")?,
        uploader_user_id: uuid_text(row, "createdByUserId")?,
        image_access_token: row.try_get("imageAccessToken")?,
        is_public: flag(row, "isPublic")?,
        is_icon: false,
        name: text(row, "name")?,
        mime_type: text(row, "fileType")?,
        bytes: row
            .try_get::<Option<Vec<u8>>, _>("file")?
            .unwrap_or_default(),
        readable_record_project_ids: Vec::new(),
    })
}

/// The GitHub App installation an event says was uninstalled, as Node's
/// webhook reads it: `installation.id`, for an `installation` event whose
/// action is `deleted`.
fn uninstalled_installation(event_name: &str, payload: &Value) -> Option<String> {
    let action = payload.get("action").and_then(Value::as_str);
    if event_name != "installation" || action != Some("deleted") {
        return None;
    }
    let installation = match payload.get("installation").and_then(|i| i.get("id")) {
        Some(Value::Number(id)) => id.to_string(),
        Some(Value::String(id)) => id.clone(),
        _ => return None,
    };
    nonempty(&installation).map(str::to_string)
}

impl PgCoreStore {
    /// The files `field` of `definition`'s records holds on the one record
    /// of `table` that `record` names in `project`, or `None` for none.
    async fn custom_field_record(
        &self,
        (route_name, table, definition): (&str, &str, &str),
        project: Uuid,
        record: Uuid,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."customFields", ARRAY(
                 SELECT f."name"::text FROM "{definition}" f
                 WHERE f."projectId" = r."projectId" AND f."deletedAt" IS NULL
                   AND f."customFieldType" IN ('File', 'MultipleFiles') AND f."name" <> ''
               ) AS "fileFields"
               FROM "{table}" r
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
        )))
        .bind(record)
        .bind(project)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let custom_fields: Option<Value> = row.try_get("customFields").map_err(failed)?;
        let file_fields: Vec<String> = row.try_get("fileFields").map_err(failed)?;
        Ok(Some(CustomFieldRecordEntry {
            project_id: project.to_string(),
            record_kind: route_name.to_string(),
            record_id: record.to_string(),
            allowed_reader_user_ids: Some(Vec::new()),
            custom_fields_readable: true,
            held_file_ids: held_files(&custom_fields.unwrap_or(Value::Null), &file_fields),
        }))
    }

    /// How many of `project`'s records of `table` hold each value of the
    /// dropdown field `name`, the most held first.
    async fn option_counts(
        &self,
        table: &str,
        project: Uuid,
        name: &str,
    ) -> Result<Vec<CustomFieldOptionCount>, DomainError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(COUNT_VALUES.replace("{table}", table)))
            .bind(project)
            .bind(name)
            .bind(COUNTED_VALUES)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        let counts = rows
            .iter()
            .map(|row| {
                Ok(CustomFieldOptionCount {
                    value: row.try_get("value")?,
                    count: u64::try_from(row.try_get::<i32, _>("count")?).unwrap_or(0),
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(failed)?;
        Ok(counts.into_iter().filter(|held| held.count > 0).collect())
    }

    /// The fields of `project` that copy the monitor field `name`, each
    /// resource's in the order Node's `findBy` reads them (`getReadSort`, then
    /// `_id`): a list kept in order - an incident's fields - in its order,
    /// the oldest first where two share a place; the others newest first. A
    /// field with no name is left out once read, as Node leaves it out.
    async fn copying_fields(
        &self,
        project: Uuid,
        name: &str,
    ) -> Result<Vec<CustomFieldCopier>, DomainError> {
        let mut copiers = Vec::new();
        for (resource, table) in MAPPING_TARGETS {
            let order = match list_order_spec(table) {
                Some(spec) => format!(
                    r#""{}" {}{}, "_id" ASC"#,
                    spec.column,
                    if spec.descending { "DESC" } else { "ASC" },
                    if spec.is_numbered_list {
                        ""
                    } else {
                        r#", "createdAt" ASC"#
                    }
                ),
                None => r#""createdAt" DESC, "_id" ASC"#.to_string(),
            };
            let names: Vec<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "name" FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL
                   AND "mapFromResourceType" = 'Monitor' AND "mapFromCustomFieldName" = $2
                   ORDER BY {order} LIMIT $3"#
            )))
            .bind(project)
            .bind(name)
            .bind(LISTED_COPIERS)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            copiers.extend(
                names
                    .into_iter()
                    .flatten()
                    .filter(|field_name| !field_name.is_empty())
                    .map(|field_name| CustomFieldCopier {
                        resource: resource.to_string(),
                        field_name,
                    }),
            );
        }
        Ok(copiers)
    }
}

#[async_trait]
impl SettingsStore for PgCoreStore {
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(r#"{FILE_COLUMNS}"_id" = $1"#)))
            .bind(id)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        row.as_ref().map(stored_file).transpose().map_err(failed)
    }

    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{FILE_COLUMNS}"imageAccessToken" = $1"#
        )))
        .bind(token)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.as_ref().map(stored_file).transpose().map_err(failed)
    }

    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        let kind = RECORD_KINDS
            .into_iter()
            .find(|(route_name, ..)| route_name.eq_ignore_ascii_case(record_kind));
        let (Some(kind), Some(project), Some(record)) = (kind, id_of(project_id), id_of(record_id))
        else {
            return Ok(None);
        };
        self.custom_field_record(kind, project, record).await
    }

    async fn can_caller_view_shown_image(
        &self,
        file: &StoredFileRecord,
        project_id: &str,
        props: &InteractionProps,
        billing_enabled: bool,
    ) -> Result<bool, DomainError> {
        shown_image_access::is_shown_to(
            self.pool(),
            self.encryption_secret.as_deref().unwrap_or_default(),
            self.previous_encryption_secret.as_deref(),
            billing_enabled,
            file,
            project_id,
            props,
        )
        .await
    }

    async fn get_custom_field_record_for_caller(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
        props: &InteractionProps,
        billing_enabled: bool,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        shown_image_access::read_custom_field_record_for_caller(
            &shown_image_access::CustomFieldRecordRequest {
                pool: self.pool(),
                encryption_secret: self.encryption_secret.as_deref().unwrap_or_default(),
                previous_encryption_secret: self.previous_encryption_secret.as_deref(),
                billing_enabled,
                project_id,
                record_kind,
                record_id,
                props,
            },
        )
        .await
    }

    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError> {
        let tables = DEFINITION_TABLES
            .into_iter()
            .find(|(path, ..)| path.eq_ignore_ascii_case(table_path));
        let (Some((path, definition, records)), Some(field)) = (tables, id_of(field_id)) else {
            return Ok(None);
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "name", "customFieldType", "projectId" FROM "{definition}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(field)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let name = text(&row, "name").map_err(failed)?;
        let field_type = text(&row, "customFieldType").map_err(failed)?;
        let project: Uuid = row.try_get("projectId").map_err(failed)?;
        if name.is_empty() {
            return Ok(None);
        }
        let mut entry = CustomFieldDefinitionEntry {
            id: field.to_string(),
            project_id: project.to_string(),
            table_path: path.to_string(),
            values: Vec::new(),
            copied_by: Vec::new(),
        };
        // Only a dropdown's options are counted and copied (Node's
        // `getCustomFieldOptionUsage`).
        if !matches!(field_type.as_str(), "Dropdown" | "MultiSelectDropdown") {
            return Ok(Some(entry));
        }
        entry.values = self.option_counts(records, project, &name).await?;
        if definition == MAPPING_SOURCE {
            entry.copied_by = self.copying_fields(project, &name).await?;
        }
        Ok(Some(entry))
    }

    async fn get_custom_field_definition_project(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<String>, DomainError> {
        let tables = DEFINITION_TABLES
            .into_iter()
            .find(|(path, ..)| path.eq_ignore_ascii_case(table_path));
        let (Some((_, definition, _)), Some(field)) = (tables, id_of(field_id)) else {
            return Ok(None);
        };
        let project: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "projectId" FROM "{definition}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "name" <> ''"#
        )))
        .bind(field)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        Ok(project.map(|project| project.to_string()))
    }

    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "domain", "domainVerificationText", "isVerified"
               FROM "Domain" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.map(|row| {
            Ok(DomainRecord {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                project_id: uuid_text(&row, "projectId")?.unwrap_or_default(),
                domain: text(&row, "domain")?,
                verification_token: text(&row, "domainVerificationText")?,
                is_verified: flag(&row, "isVerified")?,
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn upsert_domain(&self, domain: DomainRecord) -> Result<(), DomainError> {
        sqlx::query(UPSERT_DOMAIN)
            .bind(required_id(&domain.id)?)
            .bind(required_id(&domain.project_id)?)
            .bind(&domain.domain)
            .bind(&domain.verification_token)
            .bind(domain.is_verified)
            .bind(ou_db_pg::Slug::get_slug(
                nonempty(domain.domain.trim()).unwrap_or("domain"),
                Some(100),
            ))
            .bind(SYSTEM_ACTOR)
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "token", "challenge" FROM "AcmeChallenge"
               WHERE "token" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(token)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.map(|row| {
            Ok(AcmeChallengeRecord {
                token: text(&row, "token")?,
                challenge: text(&row, "challenge")?,
            })
        })
        .transpose()
        .map_err(failed)
    }

    /// Node keeps no record of a webhook: it acts on it. Of what it does, the
    /// store does what is done to rows alone: an installation of the GitHub
    /// App that was uninstalled is cleared from the projects and the code
    /// repositories that held it.
    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError> {
        let Some(installation) = uninstalled_installation(event_name, &payload) else {
            return Ok(());
        };
        for table in ["Project", "CodeRepository"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET "gitHubAppInstallationId" = NULL,
                   "version" = "version" + 1, "updatedAt" = now()
                   WHERE "gitHubAppInstallationId" = $1 AND "deletedAt" IS NULL"#
            )))
            .bind(&installation)
            .execute(self.pool())
            .await
            .map_err(failed)?;
        }
        Ok(())
    }

    async fn save_github_connect_state(
        &self,
        state_hash: &str,
        record: GitHubConnectStateRecord,
    ) -> Result<(), DomainError> {
        if let Some(cache) = &self.cache {
            let key = format!("{GITHUB_CONNECT_STATE_KEY_PREFIX}{state_hash}");
            let remaining_ms = record
                .expires_at_ms
                .saturating_sub(Utc::now().timestamp_millis())
                .max(1_000);
            let ttl = Duration::from_millis(u64::try_from(remaining_ms).unwrap_or(600_000));
            let serialized = serde_json::to_string(&record).map_err(|err| {
                tracing::warn!(error = %err, "Failed to serialize GitHub connect state");
                DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
            })?;
            cache.set(&key, serialized, ttl).await.map_err(|err| {
                tracing::warn!(error = %err, "Failed to store GitHub connect state in cache");
                DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
            })?;
            return Ok(());
        }
        let mut started = self.github_connect_states.lock();
        if started.len() >= STARTED_GITHUB_CONNECTIONS && !started.contains_key(state_hash) {
            let soonest = started
                .iter()
                .min_by_key(|(_, kept)| kept.expires_at_ms)
                .map(|(hash, _)| hash.clone());
            if let Some(soonest) = soonest {
                started.remove(&soonest);
            }
        }
        started.insert(state_hash.to_string(), record);
        Ok(())
    }

    async fn take_github_connect_state(
        &self,
        state_hash: &str,
    ) -> Result<Option<GitHubConnectStateRecord>, DomainError> {
        let key = format!("{GITHUB_CONNECT_STATE_KEY_PREFIX}{state_hash}");
        if let Some(atomic) = &self.atomic_cache {
            let raw = atomic.take(&key).await.map_err(|err| {
                tracing::warn!(error = %err, "Failed to take GitHub connect state from cache");
                DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
            })?;
            return Ok(raw.and_then(|json| serde_json::from_str(&json).ok()));
        }
        if let Some(cache) = &self.cache {
            let raw = cache.get(&key).await.map_err(|err| {
                tracing::warn!(error = %err, "Failed to read GitHub connect state from cache");
                DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
            })?;
            if raw.is_some() {
                if let Err(err) = cache.delete(&key).await {
                    tracing::warn!(error = %err, "Failed to delete GitHub connect state from cache");
                }
            }
            return Ok(raw.and_then(|json| serde_json::from_str(&json).ok()));
        }
        Ok(self.github_connect_states.lock().remove(state_hash))
    }

    async fn bind_project_github_installation(
        &self,
        project_id: &str,
        installation_id: &str,
    ) -> Result<(), DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Err(DomainError::BadData("Invalid project ID.".to_string()));
        };
        sqlx::query(
            r#"UPDATE "Project"
               SET "gitHubAppInstallationId" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(installation_id)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn list_project_ids_for_github_installation(
        &self,
        installation_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE "gitHubAppInstallationId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(installation_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        Ok(ids.into_iter().map(|id| id.to_string()).collect())
    }

    async fn import_github_repositories_for_project(
        &self,
        project_id: &str,
        installation_id: &str,
        repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok((0, 0, 0));
        };
        let names: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "CodeRepository"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let mut taken: HashSet<String> = names
            .into_iter()
            .flatten()
            .map(|name| name.to_lowercase())
            .collect();
        let (mut imported, mut reconnected, mut skipped) = (0u64, 0u64, 0u64);
        for repo in repos {
            let existing = sqlx::query(
                r#"SELECT "_id", "repositoryHostedAt", "gitHubAppInstallationId"
                   FROM "CodeRepository"
                   WHERE "projectId" = $1
                     AND LOWER("organizationName") = LOWER($2)
                     AND LOWER("repositoryName") = LOWER($3)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(&repo.organization_name)
            .bind(&repo.repository_name)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            if !existing.is_empty() {
                for row in existing {
                    let row_id: Uuid = row.try_get("_id").map_err(failed)?;
                    let hosted_at: Option<String> =
                        row.try_get("repositoryHostedAt").map_err(failed)?;
                    let cur_inst: Option<String> =
                        row.try_get("gitHubAppInstallationId").map_err(failed)?;
                    if hosted_at.as_deref() != Some("GitHub")
                        || cur_inst.as_deref() == Some(installation_id)
                    {
                        skipped += 1;
                        continue;
                    }
                    sqlx::query(
                        r#"UPDATE "CodeRepository"
                           SET "gitHubAppInstallationId" = $2, "version" = "version" + 1, "updatedAt" = now()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(row_id)
                    .bind(installation_id)
                    .execute(self.pool())
                    .await
                    .map_err(failed)?;
                    reconnected += 1;
                }
                continue;
            }

            let slug = ou_db_pg::Slug::get_slug(&repo.repository_name, Some(100));
            let branch = if repo.default_branch.trim().is_empty() {
                "main"
            } else {
                repo.default_branch.trim()
            };
            let repository_url = if repo.html_url.trim().is_empty() {
                format!(
                    "https://github.com/{}/{}",
                    repo.organization_name, repo.repository_name
                )
            } else {
                repo.html_url.trim().to_string()
            };
            let name = repo.name_beside(&taken);
            let written = sqlx::query(
                r#"INSERT INTO "CodeRepository"
                   ("_id", "projectId", "name", "description", "slug", "organizationName",
                    "repositoryName", "repositoryHostedAt", "mainBranchName", "repositoryUrl",
                    "gitHubAppInstallationId", "isGitHubCommandsEnabled",
                    "isProductionReviewEnabled", "createdByActorType", "version",
                    "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, 'GitHub', $8, $9, $10, true, true, $11, 1,
                    now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(&name)
            .bind(&repo.description)
            .bind(&slug)
            .bind(&repo.organization_name)
            .bind(&repo.repository_name)
            .bind(branch)
            .bind(&repository_url)
            .bind(installation_id)
            .bind(SYSTEM_ACTOR)
            .execute(self.pool())
            .await;
            // One repository that cannot be written does not keep the others out.
            if let Err(error) = written {
                tracing::error!(repository = %repo.full_name, %error, "Failed to import a repository from GitHub");
                skipped += 1;
                continue;
            }
            taken.insert(name.to_lowercase());
            imported += 1;
        }
        Ok((imported, reconnected, skipped))
    }

    async fn remove_github_repositories_for_installation(
        &self,
        installation_id: &str,
        full_names: &[String],
    ) -> Result<u64, DomainError> {
        let mut deleted = 0u64;
        for full_name in full_names {
            let Some((org, repo)) = full_name.split_once('/') else {
                continue;
            };
            if org.is_empty() || repo.is_empty() {
                continue;
            }
            let res = sqlx::query(
                r#"DELETE FROM "CodeRepository"
                   WHERE "gitHubAppInstallationId" = $1
                     AND LOWER("organizationName") = LOWER($2)
                     AND LOWER("repositoryName") = LOWER($3)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(installation_id)
            .bind(org)
            .bind(repo)
            .execute(self.pool())
            .await
            .map_err(failed)?;
            deleted += res.rows_affected();
        }
        Ok(deleted)
    }

    async fn find_connected_github_repository(
        &self,
        installation_id: &str,
        org: &str,
        repo: &str,
    ) -> Result<Option<GitHubCodeRepositoryRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT cr."_id", cr."projectId", cr."name", cr."organizationName",
                      cr."repositoryName", cr."mainBranchName", cr."gitHubAppInstallationId"
               FROM "CodeRepository" cr
               INNER JOIN "Project" p ON p."_id" = cr."projectId" AND p."deletedAt" IS NULL
               WHERE cr."gitHubAppInstallationId" = $1
                 AND p."gitHubAppInstallationId" = $1
                 AND LOWER(cr."organizationName") = LOWER($2)
                 AND LOWER(cr."repositoryName") = LOWER($3)
                 AND cr."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(installation_id)
        .bind(org)
        .bind(repo)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(GitHubCodeRepositoryRecord {
            id: row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed)?
                .to_string(),
            name: text(&row, "name").map_err(failed)?,
            organization_name: text(&row, "organizationName").map_err(failed)?,
            repository_name: text(&row, "repositoryName").map_err(failed)?,
            main_branch_name: row
                .try_get::<Option<String>, _>("mainBranchName")
                .map_err(failed)?
                .unwrap_or_else(|| "main".to_string()),
            git_hub_app_installation_id: row.try_get("gitHubAppInstallationId").map_err(failed)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn an_id_a_value_holds_is_nodes_hyphenated_uuid() {
        let id = "5E000000-0000-4000-8000-0000000000E1";
        assert_eq!(
            node_uuid(&format!(" {id} ")).as_deref(),
            Some("5e000000-0000-4000-8000-0000000000e1")
        );
        for refused in [
            "5e0000000000400080000000000000e1",
            "{5e000000-0000-4000-8000-0000000000e1}",
            "5e000000-0000-4000-8000-0000000000g1",
            "5e000000+0000-4000-8000-0000000000e1",
            "",
        ] {
            assert_eq!(node_uuid(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_file_field_holds_the_files_its_entries_name_each_once() {
        const A: &str = "f1000000-0000-4000-8000-000000000001";
        const B: &str = "f1000000-0000-4000-8000-000000000002";
        const C: &str = "f1000000-0000-4000-8000-000000000003";
        let fields = json!({
            "Contract": { "fileId": A.to_uppercase(), "name": "contract.pdf" },
            "Evidence": [
                { "fileId": B, "name": "one.png" },
                { "fileId": A, "name": "again.pdf" },
                { "fileId": C },
                { "fileId": "not-a-file", "name": "x" },
                { "fileId": 7, "name": "x" },
                C,
                null,
            ],
            "Notes": { "fileId": C, "name": "not a file field" },
        });
        let file_fields = [
            "Contract".to_string(),
            "Evidence".to_string(),
            "Gone".to_string(),
        ];
        assert_eq!(held_files(&fields, &file_fields), [A, B]);
        assert!(held_files(&Value::Null, &file_fields).is_empty());
    }

    #[test]
    fn only_an_uninstalled_installation_is_cleared() {
        let deleted = |id: Value| json!({ "action": "deleted", "installation": { "id": id } });
        assert_eq!(
            uninstalled_installation("installation", &deleted(json!(4242))).as_deref(),
            Some("4242")
        );
        assert_eq!(
            uninstalled_installation("installation", &deleted(json!("77"))).as_deref(),
            Some("77")
        );
        for (event, payload) in [
            ("installation", deleted(json!(""))),
            ("installation", deleted(json!(true))),
            (
                "installation",
                json!({ "action": "created", "installation": { "id": 1 } }),
            ),
            ("installation_repositories", deleted(json!(1))),
        ] {
            assert_eq!(uninstalled_installation(event, &payload), None, "{payload}");
        }
    }

    #[tokio::test]
    async fn pg_store_settings_github_connect_state_cache_and_atomic_paths_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let rec = GitHubConnectStateRecord {
            project_id: Uuid::new_v4().to_string(),
            user_id: Uuid::new_v4().to_string(),
            expires_at_ms: Utc::now().timestamp_millis() + 60_000,
        };
        // 1. Plain cache (non-atomic)
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(32));
        let store_cached = PgCoreStore::new(pool.clone()).with_cache(cache);
        store_cached
            .save_github_connect_state("h-cache", rec.clone())
            .await?;
        let taken = store_cached.take_github_connect_state("h-cache").await?;
        assert!(taken.is_some());
        assert!(store_cached
            .take_github_connect_state("h-cache")
            .await?
            .is_none());

        // 2. Atomic cache
        let atomic = Arc::new(ou_cache::LocalCacheBackend::new(32));
        let store_atomic = PgCoreStore::new(pool.clone())
            .with_cache(Arc::clone(&atomic) as Arc<dyn ou_cache::CacheBackend>)
            .with_atomic_cache(atomic);
        store_atomic
            .save_github_connect_state("h-atomic", rec.clone())
            .await?;
        let taken_a = store_atomic.take_github_connect_state("h-atomic").await?;
        assert!(taken_a.is_some());

        // 3. In-memory fallback without cache
        let store_mem = PgCoreStore::new(pool);
        store_mem.save_github_connect_state("h-mem", rec).await?;
        assert!(store_mem
            .take_github_connect_state("h-mem")
            .await?
            .is_some());
        Ok(())
    }

    #[test]
    fn many_files_of_a_custom_field_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let file = |id: &String| json!({ "fileId": id, "name": "report.pdf" });
        let files: Vec<Value> = ids.iter().chain(&ids[..1]).map(file).collect();
        let held = held_files(&json!({ "documents": files }), &["documents".to_string()]);
        assert_eq!(held.len(), ids.len());
    }
}
