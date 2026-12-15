//! Stored files, custom fields, custom domains, a project's domains, ACME
//! challenges and GitHub's calls, on PostgreSQL through `PgCoreStore` (see
//! `twin.rs`).
//!
//! What a test seeds is written as Node keeps it: a file, a challenge, a
//! custom domain (under a domain of its project, for a page of its kind) by
//! the statements below, a project's domain through the store; a record
//! holding files as an incident whose `Attachments` field, a Multiple files
//! field of its project, names them; a custom field as a dropdown of its
//! project. Kept here and laid over what the database answers: what Node
//! decides as each person asks (whether a record they may read shows an
//! image, who may read a record's files), what the option editor counts
//! from records the test does not write, and what Node keeps in no column
//! (a custom domain's certificate status and labels). The webhooks GitHub
//! sent are kept here too, as Node keeps no record of them.

use super::{key, sql, Seed, TwinStore};
use chrono::{DateTime, Utc};
use ou_db_pg::{InteractionProps, Slug};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    AcmeChallengeRecord, CustomDomainKind, CustomDomainRecord, CustomFieldDefinitionEntry,
    CustomFieldRecordEntry, DomainError, DomainRecord, GitHubCodeRepositoryRecord,
    GitHubConnectStateRecord, GitHubInstallationRepository, GitHubPullRequestTrackUpdate,
    InMemoryCoreStore, SettingsStore, StoredFileRecord,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// A settings-area record written before the store was next read.
pub(super) enum SettingsSeed {
    File(StoredFileRecord),
    Record(CustomFieldRecordEntry),
    Definition(CustomFieldDefinitionEntry),
    CustomDomain(CustomDomainRecord),
    Domain(DomainRecord),
    Challenge(AcmeChallengeRecord),
}

/// What a test last wrote of each record, for what no column says.
#[derive(Default)]
pub(super) struct SettingsWritten {
    files: HashMap<String, StoredFileRecord>,
    records: HashMap<(String, String, String), CustomFieldRecordEntry>,
    definitions: HashMap<(String, String), CustomFieldDefinitionEntry>,
    domains: HashMap<(CustomDomainKind, String), CustomDomainRecord>,
    webhooks: Vec<(String, Value)>,
}

fn record_key(project_id: &str, kind: &str, record_id: &str) -> (String, String, String) {
    (key(project_id), key(kind), key(record_id))
}

impl SettingsSeed {
    /// After users and projects, which files and domains name.
    pub(super) const fn rank(&self) -> u8 {
        3
    }

    pub(super) fn note(&self, written: &mut SettingsWritten) {
        match self {
            Self::File(file) => {
                written.files.insert(key(&file.id), file.clone());
            }
            Self::Record(entry) => {
                written.records.insert(
                    record_key(&entry.project_id, &entry.record_kind, &entry.record_id),
                    entry.clone(),
                );
            }
            Self::Definition(entry) => {
                written
                    .definitions
                    .insert((key(&entry.table_path), key(&entry.id)), entry.clone());
            }
            Self::CustomDomain(domain) => {
                written
                    .domains
                    .insert((domain.kind, key(&domain.id)), domain.clone());
            }
            Self::Domain(_) | Self::Challenge(_) => {}
        }
    }

    pub(super) fn into_memory(self, memory: &InMemoryCoreStore) {
        match self {
            Self::File(file) => memory.insert_file(file),
            Self::Record(entry) => memory.insert_custom_field_record(entry),
            Self::Definition(entry) => memory.insert_custom_field_definition(entry),
            Self::CustomDomain(domain) => memory.insert_custom_domain(domain),
            Self::Domain(domain) => memory.insert_domain(domain),
            Self::Challenge(challenge) => memory.insert_acme_challenge(challenge),
        }
    }

    pub(super) async fn into_postgres(self, store: &PgCoreStore) -> Result<(), DomainError> {
        let pool = store.pool();
        match self {
            Self::File(file) => seed_file(pool, &file).await,
            Self::Record(entry) => seed_record(pool, &entry).await,
            Self::Definition(entry) => seed_definition(pool, &entry).await,
            Self::CustomDomain(domain) => seed_custom_domain(pool, &domain).await,
            Self::Domain(domain) => store.upsert_domain(domain).await,
            Self::Challenge(challenge) => seed_challenge(pool, &challenge).await,
        }
    }
}

/// A UUID, or a refusal like the store's of a record that names none.
fn uuid(id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(id.trim()).map_err(|e| DomainError::BadData(e.to_string()))
}

/// A seed's statement that failed: one naming a row that is not there
/// cannot be in Node's tables, so it is not there to find.
fn refused(err: sqlx::Error) -> DomainError {
    let names_nothing = err
        .as_database_error()
        .and_then(|e| e.code())
        .is_some_and(|code| code == "23503");
    if names_nothing {
        return DomainError::BadData(err.to_string());
    }
    sql(err)
}

/// A file as `FileService` keeps an upload, plus real `Incident` + `ShownImage`
/// rows for every existing project listed in `readable_record_project_ids` so
/// `domain_on_postgres` exercises real `ShownImageAccess` through `PgService`.
async fn seed_file(pool: &PgPool, file: &StoredFileRecord) -> Result<(), DomainError> {
    let file_id = uuid(&file.id)?;
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "createdByUserId", "imageAccessToken",
           "isPublic", "name", "fileType", "file", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "projectId" = EXCLUDED."projectId",
           "createdByUserId" = EXCLUDED."createdByUserId",
           "imageAccessToken" = EXCLUDED."imageAccessToken", "isPublic" = EXCLUDED."isPublic",
           "name" = EXCLUDED."name", "fileType" = EXCLUDED."fileType", "file" = EXCLUDED."file""#,
    )
    .bind(file_id)
    .bind(file.project_id.as_deref().map(uuid).transpose()?)
    .bind(file.uploader_user_id.as_deref().map(uuid).transpose()?)
    .bind(&file.image_access_token)
    .bind(file.is_public)
    .bind(&file.name)
    .bind(&file.mime_type)
    .bind(&file.bytes)
    .bind(Slug::get_slug("file", Some(100)))
    .execute(pool)
    .await
    .map_err(refused)?;

    sqlx::query(r#"DELETE FROM "ShownImage" WHERE "fileId" = $1"#)
        .bind(file_id)
        .execute(pool)
        .await
        .map_err(refused)?;

    if let Some(token) = file.image_access_token.as_deref().filter(|t| !t.is_empty()) {
        for pid in &file.readable_record_project_ids {
            let Ok(project) = uuid(pid) else {
                continue;
            };
            let exists: bool =
                sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "Project" WHERE "_id" = $1)"#)
                    .bind(project)
                    .fetch_one(pool)
                    .await
                    .map_err(refused)?;
            if !exists {
                continue;
            }
            let mut made = Vec::new();
            for table in ["IncidentState", "IncidentSeverity"] {
                let id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"WITH made AS (
                         INSERT INTO "{table}" ("projectId", "name", "slug", "color", "order",
                           "version", "createdAt", "updatedAt")
                         SELECT $1, 'Seeded', $2, '#e74c3c', 1, 1, now(), now()
                         WHERE NOT EXISTS (SELECT 1 FROM "{table}" WHERE "projectId" = $1)
                         RETURNING "_id")
                       SELECT "_id" FROM made
                       UNION ALL SELECT "_id" FROM "{table}" WHERE "projectId" = $1
                       LIMIT 1"#
                )))
                .bind(project)
                .bind(Slug::get_slug(table, Some(100)))
                .fetch_one(pool)
                .await
                .map_err(refused)?;
                made.push(id);
            }
            let incident_id = Uuid::new_v4();
            let description = format!("![{}](/file/image/access-token/{token})", file.name);
            sqlx::query(
                r#"INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "version", "createdAt",
                   "updatedAt")
                   VALUES ($1, $2, 'Shown image host', $3, $4, $5, $6, 1, now(), now())"#,
            )
            .bind(incident_id)
            .bind(project)
            .bind(&description)
            .bind(Slug::get_slug("shown-image-host", Some(100)))
            .bind(made.first().copied())
            .bind(made.get(1).copied())
            .execute(pool)
            .await
            .map_err(refused)?;
            sqlx::query(
                r#"INSERT INTO "ShownImage" ("projectId", "fileId", "recordTableName",
                   "recordId", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'Incident', $3, 1, now(), now())
                   ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING"#,
            )
            .bind(project)
            .bind(file_id)
            .bind(incident_id)
            .execute(pool)
            .await
            .map_err(refused)?;
        }
    }
    Ok(())
}

/// An incident of the entry's project, in a state and of a severity of its
/// project, whose `Attachments` field holds the entry's files.
async fn seed_record(pool: &PgPool, entry: &CustomFieldRecordEntry) -> Result<(), DomainError> {
    if !entry.record_kind.eq_ignore_ascii_case("incident") {
        return Err(DomainError::Internal(format!(
            "the twin seeds no {} record",
            entry.record_kind
        )));
    }
    let project = uuid(&entry.project_id)?;
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" ("projectId", "name", "customFieldType", "version",
           "createdAt", "updatedAt")
           SELECT $1, 'Attachments', 'MultipleFiles', 1, now(), now()
           WHERE NOT EXISTS (SELECT 1 FROM "IncidentCustomField"
             WHERE "projectId" = $1 AND "name" = 'Attachments')"#,
    )
    .bind(project)
    .execute(pool)
    .await
    .map_err(refused)?;
    let mut made = Vec::new();
    for table in ["IncidentState", "IncidentSeverity"] {
        let id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"WITH made AS (
                 INSERT INTO "{table}" ("projectId", "name", "slug", "color", "order",
                   "version", "createdAt", "updatedAt")
                 SELECT $1, 'Seeded', $2, '#e74c3c', 1, 1, now(), now()
                 WHERE NOT EXISTS (SELECT 1 FROM "{table}" WHERE "projectId" = $1)
                 RETURNING "_id")
               SELECT "_id" FROM made
               UNION ALL SELECT "_id" FROM "{table}" WHERE "projectId" = $1
               LIMIT 1"#
        )))
        .bind(project)
        .bind(Slug::get_slug(table, Some(100)))
        .fetch_one(pool)
        .await
        .map_err(refused)?;
        made.push(id);
    }
    let files: Vec<Value> = entry
        .held_file_ids
        .iter()
        .map(|file| json!({ "fileId": file, "name": format!("{file}.bin") }))
        .collect();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId",
           "incidentSeverityId", "customFields", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Seeded incident', $3, $4, $5, $6, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "customFields" = EXCLUDED."customFields""#,
    )
    .bind(uuid(&entry.record_id)?)
    .bind(project)
    .bind(Slug::get_slug("seeded-incident", Some(100)))
    .bind(made.first().copied())
    .bind(made.get(1).copied())
    .bind(json!({ "Attachments": files }))
    .execute(pool)
    .await
    .map_err(refused)?;
    Ok(())
}

/// The definition tables of the custom fields a test names, by their path.
fn definition_table(path: &str) -> Result<String, DomainError> {
    let name = path.trim().trim_start_matches('/');
    let table: String = name
        .split('-')
        .map(|word| {
            let mut letters = word.chars();
            letters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(letters).collect()
            })
        })
        .collect();
    if table.ends_with("CustomField") {
        Ok(table)
    } else {
        Err(DomainError::Internal(format!(
            "no custom field table at {path}"
        )))
    }
}

/// A dropdown field of the entry's project, as its definition API makes one.
async fn seed_definition(
    pool: &PgPool,
    entry: &CustomFieldDefinitionEntry,
) -> Result<(), DomainError> {
    let table = definition_table(&entry.table_path)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "customFieldType",
           "dropdownOptions", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Priority', 'Dropdown', 'High,Low', 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "projectId" = EXCLUDED."projectId""#
    )))
    .bind(uuid(&entry.id)?)
    .bind(uuid(&entry.project_id)?)
    .execute(pool)
    .await
    .map_err(refused)?;
    Ok(())
}

/// Where a test's custom domain of `kind` is kept, and the page it serves.
const fn domain_table(kind: CustomDomainKind) -> (&'static str, &'static str) {
    match kind {
        CustomDomainKind::StatusPage => ("StatusPageDomain", "StatusPage"),
        CustomDomainKind::Dashboard => ("DashboardDomain", "Dashboard"),
        CustomDomainKind::Form => ("FormDomain", "Form"),
    }
}

/// A custom domain as its CRUD API makes one: under a domain of its
/// project, for a page of its kind, which are made when first named.
async fn seed_custom_domain(pool: &PgPool, domain: &CustomDomainRecord) -> Result<(), DomainError> {
    let (table, page_table) = domain_table(domain.kind);
    let project = uuid(&domain.project_id)?;
    let page = uuid(&domain.parent_id)?;
    // A form has no slug, but a key it is shared by.
    let (column, value) = match domain.kind {
        CustomDomainKind::StatusPage => ("slug", "$3"),
        CustomDomainKind::Dashboard => (r#"slug", "dashboardViewConfig"#, "$3, '{}'::jsonb"),
        CustomDomainKind::Form => ("shareKey", "gen_random_uuid()"),
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{page_table}" ("_id", "projectId", "name", "{column}", "version",
           "createdAt", "updatedAt") VALUES ($1, $2, 'Seeded page', {value}, 1, now(), now())
           ON CONFLICT ("_id") DO NOTHING"#
    )))
    .bind(page)
    .bind(project)
    .bind(Slug::get_slug(page_table, Some(100)))
    .execute(pool)
    .await
    .map_err(refused)?;
    let (subdomain, apex) = domain
        .full_domain
        .split_once('.')
        .unwrap_or((domain.full_domain.as_str(), "test"));
    let apex_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Domain" ("projectId", "domain", "domainVerificationText", "isVerified",
           "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, true, $4, 1, now(), now()) RETURNING "_id""#,
    )
    .bind(project)
    .bind(apex)
    .bind(format!(
        "oneuptime-verification-{}",
        Uuid::new_v4().simple()
    ))
    .bind(Slug::get_slug(apex, Some(100)))
    .fetch_one(pool)
    .await
    .map_err(refused)?;
    let page_column = domain.kind.parent_column();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "domainId", "{page_column}", "subdomain",
           "fullDomain", "cnameVerificationToken", "isCnameVerified", "isSslProvisioned",
           "isCustomCertificate", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "fullDomain" = EXCLUDED."fullDomain",
           "cnameVerificationToken" = EXCLUDED."cnameVerificationToken",
           "isCnameVerified" = EXCLUDED."isCnameVerified",
           "isSslProvisioned" = EXCLUDED."isSslProvisioned",
           "isCustomCertificate" = EXCLUDED."isCustomCertificate""#
    )))
    .bind(uuid(&domain.id)?)
    .bind(project)
    .bind(apex_id)
    .bind(page)
    .bind(subdomain)
    .bind(&domain.full_domain)
    .bind(&domain.cname_verification_token)
    .bind(domain.is_cname_verified)
    .bind(domain.is_ssl_provisioned)
    .bind(domain.is_custom_certificate)
    .execute(pool)
    .await
    .map_err(refused)?;
    Ok(())
}

/// A challenge as the certificate orderer leaves one.
async fn seed_challenge(pool: &PgPool, challenge: &AcmeChallengeRecord) -> Result<(), DomainError> {
    sqlx::query(
        r#"INSERT INTO "AcmeChallenge" ("token", "challenge", "domain", "version", "createdAt",
           "updatedAt") VALUES ($1, $2, 'acme.test', 1, now(), now())"#,
    )
    .bind(&challenge.token)
    .bind(&challenge.challenge)
    .execute(pool)
    .await
    .map_err(refused)?;
    Ok(())
}

impl TwinStore {
    pub fn insert_file(&self, file: StoredFileRecord) {
        self.seed(Seed::Settings(SettingsSeed::File(file)));
    }

    pub fn insert_custom_field_record(&self, entry: CustomFieldRecordEntry) {
        self.seed(Seed::Settings(SettingsSeed::Record(entry)));
    }

    pub fn insert_custom_field_definition(&self, entry: CustomFieldDefinitionEntry) {
        self.seed(Seed::Settings(SettingsSeed::Definition(entry)));
    }

    pub fn insert_custom_domain(&self, domain: CustomDomainRecord) {
        self.seed(Seed::Settings(SettingsSeed::CustomDomain(domain)));
    }

    pub fn insert_domain(&self, domain: DomainRecord) {
        self.seed(Seed::Settings(SettingsSeed::Domain(domain)));
    }

    pub fn insert_acme_challenge(&self, challenge: AcmeChallengeRecord) {
        self.seed(Seed::Settings(SettingsSeed::Challenge(challenge)));
    }

    /// Every webhook GitHub sent, in order.
    pub fn github_webhooks(&self) -> Vec<(String, Value)> {
        match self.written() {
            Some(written) => written.settings.webhooks.clone(),
            None => self.memory().github_webhooks(),
        }
    }

    fn overlay_file(&self, mut file: StoredFileRecord) -> StoredFileRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.settings.files.get(&key(&file.id)).cloned())
        {
            file.is_icon = seeded.is_icon;
        }
        file
    }
}

#[async_trait::async_trait]
impl SettingsStore for TwinStore {
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_file_by_id(id).await;
        };
        Ok(pg.get_file_by_id(id).await?.map(|f| self.overlay_file(f)))
    }

    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_file_by_access_token(token).await;
        };
        Ok(pg
            .get_file_by_access_token(token)
            .await?
            .map(|f| self.overlay_file(f)))
    }

    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_custom_field_record(project_id, record_kind, record_id)
                .await;
        };
        let entry = pg
            .get_custom_field_record(project_id, record_kind, record_id)
            .await?;
        Ok(entry.map(|mut entry| {
            let seeded = self.written().and_then(|w| {
                w.settings
                    .records
                    .get(&record_key(project_id, record_kind, record_id))
                    .cloned()
            });
            if let Some(seeded) = seeded {
                entry.allowed_reader_user_ids = seeded.allowed_reader_user_ids;
                entry.custom_fields_readable = seeded.custom_fields_readable;
            }
            entry
        }))
    }

    async fn can_caller_view_shown_image(
        &self,
        file: &StoredFileRecord,
        project_id: &str,
        props: &InteractionProps,
        billing_enabled: bool,
    ) -> Result<bool, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .can_caller_view_shown_image(file, project_id, props, billing_enabled)
                .await;
        };
        pg.can_caller_view_shown_image(file, project_id, props, billing_enabled)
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
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_custom_field_record_for_caller(
                    project_id,
                    record_kind,
                    record_id,
                    props,
                    billing_enabled,
                )
                .await;
        };
        let entry = pg
            .get_custom_field_record_for_caller(
                project_id,
                record_kind,
                record_id,
                props,
                billing_enabled,
            )
            .await?;
        Ok(entry.map(|mut entry| {
            let seeded = self.written().and_then(|w| {
                w.settings
                    .records
                    .get(&record_key(project_id, record_kind, record_id))
                    .cloned()
            });
            if let Some(seeded) = seeded {
                if seeded.allowed_reader_user_ids.is_some() {
                    entry.allowed_reader_user_ids = seeded.allowed_reader_user_ids;
                }
                if !seeded.custom_fields_readable {
                    entry.custom_fields_readable = false;
                }
            }
            entry
        }))
    }

    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_custom_field_definition(table_path, field_id)
                .await;
        };
        let entry = pg.get_custom_field_definition(table_path, field_id).await?;
        Ok(entry.map(|mut entry| {
            let seeded = self.written().and_then(|w| {
                w.settings
                    .definitions
                    .get(&(key(table_path), key(field_id)))
                    .cloned()
            });
            if let Some(seeded) = seeded {
                entry.values = seeded.values;
                entry.copied_by = seeded.copied_by;
            }
            entry
        }))
    }

    async fn get_custom_domain(
        &self,
        kind: CustomDomainKind,
        id: &str,
    ) -> Result<Option<CustomDomainRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_custom_domain(kind, id).await;
        };
        Ok(pg
            .get_custom_domain(kind, id)
            .await?
            .map(|d| self.overlay_domain(d)))
    }

    async fn list_custom_domains_for_parent(
        &self,
        kind: CustomDomainKind,
        parent_id: &str,
    ) -> Result<Vec<CustomDomainRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .list_custom_domains_for_parent(kind, parent_id)
                .await;
        };
        let domains = pg.list_custom_domains_for_parent(kind, parent_id).await?;
        Ok(domains
            .into_iter()
            .map(|d| self.overlay_domain(d))
            .collect())
    }

    async fn list_custom_domains_for_parent_as_caller(
        &self,
        kind: CustomDomainKind,
        parent_id: &str,
        props: &InteractionProps,
        billing_enabled: bool,
    ) -> Result<Vec<CustomDomainRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .list_custom_domains_for_parent_as_caller(kind, parent_id, props, billing_enabled)
                .await;
        };
        let domains = pg
            .list_custom_domains_for_parent_as_caller(kind, parent_id, props, billing_enabled)
            .await?;
        Ok(domains
            .into_iter()
            .map(|d| self.overlay_domain(d))
            .collect())
    }

    async fn get_acme_certificate_expiries(
        &self,
        domains: &[String],
    ) -> Result<HashMap<String, DateTime<Utc>>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_acme_certificate_expiries(domains).await;
        };
        pg.get_acme_certificate_expiries(domains).await
    }

    async fn upsert_custom_domain(&self, domain: CustomDomainRecord) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_custom_domain(domain).await;
        };
        if let Some(mut written) = self.written() {
            written
                .settings
                .domains
                .insert((domain.kind, key(&domain.id)), domain.clone());
        }
        pg.upsert_custom_domain(domain).await
    }

    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_domain(id).await;
        };
        pg.get_domain(id).await
    }

    async fn upsert_domain(&self, domain: DomainRecord) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_domain(domain).await;
        };
        pg.upsert_domain(domain).await
    }

    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_acme_challenge(token).await;
        };
        pg.get_acme_challenge(token).await
    }

    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .record_github_webhook(event_name, payload)
                .await;
        };
        if let Some(mut written) = self.written() {
            written
                .settings
                .webhooks
                .push((event_name.to_string(), payload.clone()));
        }
        pg.record_github_webhook(event_name, payload).await
    }

    async fn save_github_connect_state(
        &self,
        state_hash: &str,
        record: GitHubConnectStateRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .save_github_connect_state(state_hash, record)
                .await;
        };
        pg.save_github_connect_state(state_hash, record).await
    }

    async fn take_github_connect_state(
        &self,
        state_hash: &str,
    ) -> Result<Option<GitHubConnectStateRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().take_github_connect_state(state_hash).await;
        };
        pg.take_github_connect_state(state_hash).await
    }

    async fn bind_project_github_installation(
        &self,
        project_id: &str,
        installation_id: &str,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .bind_project_github_installation(project_id, installation_id)
                .await;
        };
        pg.bind_project_github_installation(project_id, installation_id)
            .await
    }

    async fn list_project_ids_for_github_installation(
        &self,
        installation_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .list_project_ids_for_github_installation(installation_id)
                .await;
        };
        pg.list_project_ids_for_github_installation(installation_id)
            .await
    }

    async fn import_github_repositories_for_project(
        &self,
        project_id: &str,
        installation_id: &str,
        repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .import_github_repositories_for_project(project_id, installation_id, repos)
                .await;
        };
        pg.import_github_repositories_for_project(project_id, installation_id, repos)
            .await
    }

    async fn remove_github_repositories_for_installation(
        &self,
        installation_id: &str,
        full_names: &[String],
    ) -> Result<u64, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .remove_github_repositories_for_installation(installation_id, full_names)
                .await;
        };
        pg.remove_github_repositories_for_installation(installation_id, full_names)
            .await
    }

    async fn find_connected_github_repository(
        &self,
        installation_id: &str,
        org: &str,
        repo: &str,
    ) -> Result<Option<GitHubCodeRepositoryRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .find_connected_github_repository(installation_id, org, repo)
                .await;
        };
        pg.find_connected_github_repository(installation_id, org, repo)
            .await
    }

    async fn enqueue_github_ai_run(
        &self,
        project_id: &str,
        code_repository_id: &str,
        command_type: &str,
        surface: &str,
        conversation_number: u64,
        instruction: &str,
    ) -> Result<String, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .enqueue_github_ai_run(
                    project_id,
                    code_repository_id,
                    command_type,
                    surface,
                    conversation_number,
                    instruction,
                )
                .await;
        };
        pg.enqueue_github_ai_run(
            project_id,
            code_repository_id,
            command_type,
            surface,
            conversation_number,
            instruction,
        )
        .await
    }

    async fn update_open_fix_pull_requests(
        &self,
        installation_id: &str,
        org: &str,
        repo: &str,
        pr_number: i32,
        update: GitHubPullRequestTrackUpdate,
    ) -> Result<u64, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .update_open_fix_pull_requests(installation_id, org, repo, pr_number, update)
                .await;
        };
        pg.update_open_fix_pull_requests(installation_id, org, repo, pr_number, update)
            .await
    }
}

impl TwinStore {
    fn overlay_domain(&self, mut domain: CustomDomainRecord) -> CustomDomainRecord {
        if let Some(seeded) = self.written().and_then(|w| {
            w.settings
                .domains
                .get(&(domain.kind, key(&domain.id)))
                .cloned()
        }) {
            domain.label_ids = seeded.label_ids;
            domain.certificate_status = seeded.certificate_status;
        }
        domain
    }
}
