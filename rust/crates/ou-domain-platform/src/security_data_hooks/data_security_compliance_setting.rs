//! `DataSecurityComplianceSettingService`'s hooks (Node's
//! `DataSecurityComplianceSettingService.ts` at `9d77202ce4e`): what a resource turned off of a
//! compliance framework. A setting names a resource of the project, one of the frameworks the
//! Compliance pages score and, when it is about one requirement, a requirement that framework
//! has; there is one per resource, framework, requirement, namespace and object. A Kubernetes
//! cluster's own frameworks are set on a cluster only, for the whole cluster or one namespace,
//! and one object's failing finding can be accepted - with a reason, always, and maybe until a
//! date still to come. Who turned a setting off, and when, is OneUptime's to write; and a
//! cluster's setting made, changed or removed makes the cluster's compliance summary due.

use super::common::{date_of, date_text, id_of, now, select, table, SecurityDataHookDeps};
use super::compliance_catalog::{
    is_compliance_framework, is_data_store_resource_kind, is_requirement_of,
};
use super::data_rows::{any_of, refuse_server_set_columns, root};
use crate::data_observability::js::js_trim;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_kubernetes::compliance::catalog::is_kubernetes_compliance_requirement;
use ou_kubernetes::compliance::framework::{
    is_cluster_scoped_compliance_object_kind, is_kubernetes_compliance_object_kind,
    is_kubernetes_namespace_name, is_kubernetes_object_name, KubernetesComplianceFramework,
    KUBERNETES_COMPLIANCE_OBJECT_KINDS,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Who turned a setting off, under each name of the reference.
const TURNED_OFF_BY_KEYS: [&str; 2] = ["turnedOffByUserId", "turnedOffByUser"];

/// The longest reason a setting keeps (`ColumnLength.LongText`).
pub const NOTE_MAX_LENGTH: usize = 500;

/// Why an acceptance is refused that says not why.
pub const SAY_WHY_ACCEPTED_MESSAGE: &str =
    "Say why this finding is accepted. The reason is kept with it, for whoever reviews it.";

/// Why an expiry is refused on what is not an acceptance.
pub const ONLY_AN_ACCEPTANCE_EXPIRES_MESSAGE: &str =
    "Only an accepted finding expires. Leave the expiry empty.";

/// Why an expiry is refused that has passed.
pub const EXPIRY_TO_COME_MESSAGE: &str =
    "Choose an expiry still to come, or none to keep the finding accepted until it is revoked.";

/// Text a setting names, trimmed: empty for none (`readRequirement`, `readNamespace`,
/// `readObjectPart`).
fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| js_trim(text).to_string())
        .unwrap_or_default()
}

/// `readNote`: why it does not apply, as it is stored - trimmed, none for an empty one, and
/// refused in words when longer than its column holds.
pub fn read_note(value: Option<&Value>) -> Result<Option<String>, DbError> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Ok(None);
    };
    let note = js_trim(text);
    if note.encode_utf16().count() > NOTE_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "Write the reason in {NOTE_MAX_LENGTH} characters or fewer."
        )));
    }
    Ok((!note.is_empty()).then(|| note.to_string()))
}

/// `readExpiry`: when an accepted finding fails again, as it is stored - none for an empty
/// one; a value that is no date and time is refused in words.
pub fn read_expiry(value: Option<&Value>) -> Result<Option<DateTime<Utc>>, DbError> {
    let refusal = || {
        DbError::BadData(
            "Write the expiry as a date and time, or leave it empty to keep the finding accepted until it is revoked.".to_string(),
        )
    };
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        // A date and time as text, or as the wire writes a `Date`; a number of milliseconds
        // is not one.
        Some(sent @ (Value::String(_) | Value::Object(_))) => {
            date_of(sent).map(Some).ok_or_else(refusal)
        }
        Some(_) => Err(refusal()),
    }
}

/// `isKubernetesAcceptanceInForce`: an acceptance with no expiry, or one still to come, or one
/// whose expiry reads as no date.
fn is_acceptance_in_force(expires_at: Option<&Value>, now: DateTime<Utc>) -> bool {
    match expires_at {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) if text.is_empty() => true,
        Some(value) => date_of(value).is_none_or(|at| at > now),
    }
}

/// `assertExpiryToCome`.
fn assert_expiry_to_come(expires_at: Option<DateTime<Utc>>) -> Result<(), DbError> {
    match expires_at {
        Some(at) if at <= now() => Err(DbError::BadData(EXPIRY_TO_COME_MESSAGE.to_string())),
        _ => Ok(()),
    }
}

/// `normalizeNote` and `normalizeExpiry`: a reason and an expiry the write sets, read as they
/// are stored; a write without one is left alone.
fn normalize_note_and_expiry(data: &mut PgRow) -> Result<(), DbError> {
    if data.contains_key("note") {
        let note = read_note(data.get("note"))?;
        data.insert("note".to_string(), note.map_or(Value::Null, Value::String));
    }
    if data.contains_key("expiresAt") {
        let expires_at = read_expiry(data.get("expiresAt"))?;
        data.insert(
            "expiresAt".to_string(),
            expires_at.map_or(Value::Null, |at| Value::String(date_text(at))),
        );
    }
    Ok(())
}

/// `checkAcceptedObject`: the object an accepted finding names, checked and stored as a
/// finding names it, and the namespace it is in - none for a cluster-wide kind, and its own
/// name for a namespace.
fn check_accepted_object(data: &mut PgRow, namespace: String) -> Result<String, DbError> {
    let object_kind = read_text(data.get("objectKind"));
    let object_name = read_text(data.get("objectName"));
    if !is_kubernetes_compliance_object_kind(&object_kind) {
        let kind = if object_kind.is_empty() {
            "That"
        } else {
            object_kind.as_str()
        };
        return Err(DbError::BadData(format!(
            "{kind} is not a kind of object a finding names. Choose one of {}.",
            KUBERNETES_COMPLIANCE_OBJECT_KINDS.join(", ")
        )));
    }
    if !is_kubernetes_object_name(&object_name) {
        return Err(DbError::BadData(
            "Name the object as Kubernetes does: at most 253 characters, with no slash or space."
                .to_string(),
        ));
    }
    data.insert("objectKind".to_string(), Value::String(object_kind.clone()));
    data.insert("objectName".to_string(), Value::String(object_name.clone()));
    if is_cluster_scoped_compliance_object_kind(&object_kind) {
        if !namespace.is_empty() {
            return Err(DbError::BadData(format!(
                "A {object_kind} belongs to no namespace. Leave the namespace empty."
            )));
        }
        return Ok(String::new());
    }
    if object_kind == "Namespace" {
        if !namespace.is_empty() && namespace != object_name {
            return Err(DbError::BadData(
                "A namespace's finding is the namespace's own. Name the namespace itself, or leave the namespace empty.".to_string(),
            ));
        }
        if !is_kubernetes_namespace_name(&object_name) {
            return Err(DbError::BadData(format!(
                "{object_name} is not a namespace's name. Write it as Kubernetes does: lowercase letters, digits and hyphens, at most 63 characters."
            )));
        }
        return Ok(object_name);
    }
    if namespace.is_empty() {
        return Err(DbError::BadData(format!(
            "Choose the namespace the {object_kind} is in."
        )));
    }
    Ok(namespace)
}

/// `isResourceOfProject`: whether the record a setting names is the project's own.
async fn is_resource_of_project(
    pool: &PgPool,
    kind: &str,
    id: Uuid,
    project_id: Uuid,
) -> Result<bool, DbError> {
    // Only the kinds a setting may name reach here (`is_data_store_resource_kind`).
    let sql = format!(
        r#"SELECT EXISTS (SELECT 1 FROM "{kind}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))
}

/// The Kubernetes clusters these settings are of (`getClusterIds`).
fn cluster_ids(settings: &[PgRow]) -> Vec<Uuid> {
    settings
        .iter()
        .filter(|setting| {
            setting.get("resourceType").and_then(Value::as_str) == Some("KubernetesCluster")
        })
        .filter_map(|setting| id_of(setting, "resourceId"))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect()
}

/// `KubernetesClusterService.markComplianceSummaryDue`: the clusters' compliance summaries due
/// at once - OneUptime's own bookkeeping after the person's write, logged when it fails and
/// never handed on (`markClustersDue`).
async fn mark_clusters_due(postgres: Option<&PgPool>, mut cluster_ids: Vec<Uuid>) {
    cluster_ids.sort_unstable();
    cluster_ids.dedup();
    if cluster_ids.is_empty() {
        return;
    }
    let marked = match postgres {
        Some(pool) => sqlx::query(
            r#"UPDATE "KubernetesCluster" SET "complianceSummaryDueAt" = now() WHERE "_id" = ANY($1::uuid[])"#,
        )
        .bind(&cluster_ids)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string()),
        None => Err("the database is not reachable from this process".to_string()),
    };
    if let Err(error) = marked {
        let ids: Vec<String> = cluster_ids.iter().map(Uuid::to_string).collect();
        tracing::error!(
            "Kubernetes compliance summaries of clusters {} were not marked due: {error}",
            ids.join(", ")
        );
    }
}

/// The clusters of the settings a delete removes, read before they go.
struct DeletedClusters(Vec<Uuid>);

/// `DataSecurityComplianceSettingService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataSecurityComplianceSettingHooks {
    deps: SecurityDataHookDeps,
}

impl DataSecurityComplianceSettingHooks {
    /// The hooks, reading the project's resources and marking its clusters in `deps`'s
    /// database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    fn pool(&self) -> Result<&PgPool, DbError> {
        self.deps.postgres.as_ref().ok_or_else(|| {
            DbError::Database(
                "The setting could not be checked: the database is not reachable from this process.".to_string(),
            )
        })
    }
}

#[async_trait]
impl ModelHooks for DataSecurityComplianceSettingHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Who turned it off, and when, are OneUptime's to write.
        refuse_server_set_columns(&create_by, ctx.table, &["turnedOffAt"])?;
        let tenant = create_by.props.normalized_tenant_id();
        let data = &mut create_by.data;
        let resource_type = data
            .get("resourceType")
            .and_then(Value::as_str)
            .filter(|kind| is_data_store_resource_kind(kind))
            .map(str::to_string)
            .ok_or_else(|| {
                DbError::BadData(
                    "Choose a resource: a Kubernetes cluster, a Docker or Podman host, a database, a cloud resource or a service.".to_string(),
                )
            })?;
        let Some(resource_id) = data.get("resourceId").and_then(relation_id::read) else {
            return Err(DbError::BadData(
                "Choose the resource this setting is for.".to_string(),
            ));
        };
        let framework = data
            .get("framework")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let requirement = read_text(data.get("requirement"));
        let mut namespace = read_text(data.get("namespace"));
        // A setting that names one object accepts that object's finding.
        let is_acceptance = !read_text(data.get("objectKind")).is_empty()
            || !read_text(data.get("objectName")).is_empty();
        if let Some(of_a_cluster) = KubernetesComplianceFramework::parse(&framework) {
            if resource_type != "KubernetesCluster" {
                return Err(DbError::BadData(format!(
                    "{framework} scores a Kubernetes cluster. Choose a Kubernetes cluster for this setting."
                )));
            }
            if !requirement.is_empty()
                && !is_kubernetes_compliance_requirement(of_a_cluster, &requirement)
            {
                return Err(DbError::BadData(format!(
                    "{requirement} is not a control {framework} is scored on. Choose one of its controls, or none for the whole framework."
                )));
            }
            if !namespace.is_empty() && !is_kubernetes_namespace_name(&namespace) {
                return Err(DbError::BadData(format!(
                    "{namespace} is not a namespace's name. Write it as Kubernetes does: lowercase letters, digits and hyphens, at most 63 characters."
                )));
            }
            if is_acceptance {
                namespace = check_accepted_object(data, namespace)?;
            }
        } else if is_compliance_framework(&framework) {
            if !requirement.is_empty() && !is_requirement_of(&framework, &requirement) {
                return Err(DbError::BadData(format!(
                    "{requirement} is not a requirement of {framework}. Choose one of its requirements, or none for the whole framework."
                )));
            }
            if !namespace.is_empty() {
                return Err(DbError::BadData(
                    "Only a Kubernetes cluster's own frameworks can be turned off for one namespace. Leave the namespace empty.".to_string(),
                ));
            }
            if is_acceptance {
                return Err(DbError::BadData(
                    "Only a Kubernetes cluster's own frameworks accept one object's finding. Leave the object empty.".to_string(),
                ));
            }
        } else {
            return Err(DbError::BadData(
                "Choose one of the frameworks the Compliance pages score.".to_string(),
            ));
        }
        let or_none = |text: &str| {
            if text.is_empty() {
                Value::Null
            } else {
                Value::String(text.to_string())
            }
        };
        // Stored as the catalog names it, or empty for the whole framework and resource.
        data.insert("requirement".to_string(), or_none(&requirement));
        data.insert("namespace".to_string(), or_none(&namespace));
        if !is_acceptance {
            data.insert("objectKind".to_string(), Value::Null);
            data.insert("objectName".to_string(), Value::Null);
        }
        normalize_note_and_expiry(data)?;
        let expires_at = data.get("expiresAt").and_then(date_of);
        if is_acceptance {
            // Accepted, it says why; made revoked, there is nothing to explain yet.
            let has_note = data
                .get("note")
                .and_then(Value::as_str)
                .is_some_and(|note| !note.is_empty());
            if data.get("isEnabled") != Some(&Value::Bool(true)) && !has_note {
                return Err(DbError::BadData(SAY_WHY_ACCEPTED_MESSAGE.to_string()));
            }
            assert_expiry_to_come(expires_at)?;
        } else if expires_at.is_some() {
            return Err(DbError::BadData(
                ONLY_AN_ACCEPTANCE_EXPIRES_MESSAGE.to_string(),
            ));
        }
        let Some(project_id) = data.get("projectId").and_then(relation_id::read).or(tenant) else {
            return Err(DbError::BadData(
                "Choose the project this setting is for.".to_string(),
            ));
        };
        let not_in_project = || {
            DbError::BadData(
                "This resource is not in this project. Choose one of the project's resources."
                    .to_string(),
            )
        };
        let (Ok(resource_uuid), Ok(project_uuid)) =
            (Uuid::parse_str(&resource_id), Uuid::parse_str(&project_id))
        else {
            return Err(not_in_project());
        };
        if !is_resource_of_project(self.pool()?, &resource_type, resource_uuid, project_uuid)
            .await?
        {
            return Err(not_in_project());
        }
        let query = Map::from_iter([
            ("projectId".to_string(), Value::String(project_id)),
            ("resourceType".to_string(), Value::String(resource_type)),
            (
                "resourceId".to_string(),
                Value::String(resource_uuid.to_string()),
            ),
            ("framework".to_string(), Value::String(framework)),
        ]);
        let existing = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&select(&[
                    "_id",
                    "requirement",
                    "namespace",
                    "objectKind",
                    "objectName",
                ])),
                None,
                0,
                1000,
                &root(),
                false,
            )
            .await?;
        let data = &create_by.data;
        let same =
            |row: &PgRow, field: &str| read_text(row.get(field)) == read_text(data.get(field));
        let named_already = existing.rows.iter().any(|row| {
            same(row, "requirement")
                && same(row, "namespace")
                && same(row, "objectKind")
                && same(row, "objectName")
        });
        if named_already {
            return Err(DbError::BadData(if is_acceptance {
                "This finding already has an acceptance for this. Change that one instead."
                    .to_string()
            } else {
                "This resource already has a setting for this. Change that setting instead."
                    .to_string()
            }));
        }
        Ok(OnCreate::new(create_by))
    }

    /// Who turned it off, and when, written once the create passed every permission check: no
    /// caller may write either. A setting made off is turned off by whoever made it; one made
    /// on, by nobody.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let user_id = on_create.create_by.props.user_id.clone();
        let data = &mut on_create.create_by.data;
        if data.get("isEnabled") == Some(&Value::Bool(true)) {
            return Ok(());
        }
        data.insert("turnedOffAt".to_string(), Value::String(date_text(now())));
        if let Some(user_id) = user_id {
            relation_id::stamp(data, &TURNED_OFF_BY_KEYS, Some(&user_id));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        mark_clusters_due(
            self.deps.postgres.as_ref(),
            cluster_ids(std::slice::from_ref(&created)),
        )
        .await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        normalize_note_and_expiry(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }

    /// The same for a change, decided on the rows the update writes: turning it off says who
    /// and when, unless it was off already - an acceptance turned off again once it expired
    /// is accepted again - and turning it on again says nobody. Accepted, it keeps a reason,
    /// and only it may expire, at a date still to come.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let data = &mut update_by.data;
        let is_enabled = data.get("isEnabled").and_then(Value::as_bool);
        let turns_on = data.get("isEnabled") == Some(&Value::Bool(true));
        let turns_off = data.get("isEnabled") == Some(&Value::Bool(false));
        let writes_expiry = data.get("expiresAt").is_some_and(|value| !value.is_null());
        let clears_note = data.contains_key("note")
            && !data
                .get("note")
                .and_then(Value::as_str)
                .is_some_and(|note| !note.is_empty());
        if turns_on {
            data.insert("turnedOffAt".to_string(), Value::Null);
            relation_id::stamp(data, &TURNED_OFF_BY_KEYS, None);
        }
        if !turns_off && !writes_expiry && !clears_note {
            return Ok(());
        }
        let current = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                update_by,
                &select(&["_id", "isEnabled", "objectName", "note", "expiresAt"]),
            )
            .await?;
        let at = now();
        let is_acceptance = |row: &PgRow| !read_text(row.get("objectName")).is_empty();
        let row_enabled = |row: &PgRow| row.get("isEnabled") == Some(&Value::Bool(true));
        if writes_expiry {
            if current.iter().any(|row| !is_acceptance(row)) {
                return Err(DbError::BadData(
                    ONLY_AN_ACCEPTANCE_EXPIRES_MESSAGE.to_string(),
                ));
            }
            assert_expiry_to_come(update_by.data.get("expiresAt").and_then(date_of))?;
        }
        // An acceptance that stays accepted keeps its reason.
        let stays_accepted = |row: &PgRow| {
            is_acceptance(row) && (turns_off || (is_enabled != Some(true) && !row_enabled(row)))
        };
        if clears_note && current.iter().any(stays_accepted) {
            return Err(DbError::BadData(
                "An accepted finding keeps its reason. Write why it is accepted, or revoke it."
                    .to_string(),
            ));
        }
        if !turns_off {
            return Ok(());
        }
        let writes_note = update_by
            .data
            .get("note")
            .and_then(Value::as_str)
            .is_some_and(|note| !note.is_empty());
        let without_reason =
            |row: &PgRow| is_acceptance(row) && read_note(row.get("note")).ok().flatten().is_none();
        if !writes_note && current.iter().any(without_reason) {
            return Err(DbError::BadData(SAY_WHY_ACCEPTED_MESSAGE.to_string()));
        }
        // Off already, and - an acceptance - not expired: who and when stay.
        let stays_off = !current.is_empty()
            && current.iter().all(|row| {
                !row_enabled(row)
                    && (!is_acceptance(row) || is_acceptance_in_force(row.get("expiresAt"), at))
            });
        if stays_off {
            return Ok(());
        }
        let user_id = update_by.props.user_id.clone();
        let data = &mut update_by.data;
        data.insert("turnedOffAt".to_string(), Value::String(date_text(at)));
        relation_id::stamp(data, &TURNED_OFF_BY_KEYS, user_id.as_deref());
        Ok(())
    }

    /// A setting's cluster never changes, so it is read after the update.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let query = Map::from_iter([
            ("_id".to_string(), any_of(updated_ids)),
            (
                "resourceType".to_string(),
                Value::String("KubernetesCluster".to_string()),
            ),
        ]);
        let settings = ctx
            .service
            .find_by(
                table("DataSecurityComplianceSetting")?,
                query,
                Some(&select(&["_id", "resourceType", "resourceId"])),
                None,
                0,
                ou_wire::LIMIT_MAX,
                &root(),
                false,
            )
            .await?;
        mark_clusters_due(self.deps.postgres.as_ref(), cluster_ids(&settings.rows)).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let settings = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "resourceType", "resourceId"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedClusters(cluster_ids(&settings))),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(DeletedClusters(cluster_ids)) =
            on_delete.carry_forward.take::<DeletedClusters>()
        {
            mark_clusters_due(self.deps.postgres.as_ref(), cluster_ids).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_reason_is_trimmed_and_held_to_its_column() {
        assert_eq!(
            read_note(Some(&json!("  kept  "))).ok(),
            Some(Some("kept".to_string()))
        );
        assert_eq!(read_note(Some(&json!("   "))).ok(), Some(None));
        assert_eq!(read_note(Some(&json!(5))).ok(), Some(None));
        assert_eq!(
            refusal(read_note(Some(&json!("x".repeat(501))))),
            "Write the reason in 500 characters or fewer."
        );
    }

    #[test]
    fn an_expiry_is_a_date_and_time() {
        assert_eq!(read_expiry(Some(&json!(""))).ok(), Some(None));
        assert!(read_expiry(Some(&json!("2030-01-01T00:00:00Z"))).is_ok_and(|at| at.is_some()));
        let expected = "Write the expiry as a date and time, or leave it empty to keep the finding accepted until it is revoked.";
        assert_eq!(refusal(read_expiry(Some(&json!("soon")))), expected);
        assert_eq!(
            refusal(read_expiry(Some(&json!(1_900_000_000_000_i64)))),
            expected
        );
        assert!(is_acceptance_in_force(None, now()));
        assert!(is_acceptance_in_force(Some(&json!("not a date")), now()));
        assert!(!is_acceptance_in_force(
            Some(&json!("2000-01-01T00:00:00Z")),
            now()
        ));
        assert_eq!(
            refusal(assert_expiry_to_come(Some(
                now() - chrono::Duration::minutes(1)
            ))),
            EXPIRY_TO_COME_MESSAGE
        );
    }

    #[test]
    fn an_accepted_object_is_named_as_a_finding_names_it() {
        let check = |kind: &str, name: &str, namespace: &str| {
            let mut data = Map::from_iter([
                ("objectKind".to_string(), json!(kind)),
                ("objectName".to_string(), json!(name)),
            ]);
            check_accepted_object(&mut data, namespace.to_string())
        };
        assert_eq!(
            check(" Deployment ", " api ", "shop").ok(),
            Some("shop".to_string())
        );
        assert_eq!(check("Node", "ip-10-0-0-1", "").ok(), Some(String::new()));
        assert_eq!(
            check("Namespace", "shop", "").ok(),
            Some("shop".to_string())
        );
        assert!(refusal(check("Secret", "db", "shop")).starts_with(
            "Secret is not a kind of object a finding names. Choose one of Deployment, StatefulSet,"
        ));
        assert!(refusal(check("", "db", "shop")).starts_with("That is not a kind of object"));
        assert_eq!(
            refusal(check("Pod", "a/b", "shop")),
            "Name the object as Kubernetes does: at most 253 characters, with no slash or space."
        );
        assert_eq!(
            refusal(check("ClusterRole", "admin", "shop")),
            "A ClusterRole belongs to no namespace. Leave the namespace empty."
        );
        assert_eq!(
            refusal(check("Namespace", "shop", "other")),
            "A namespace's finding is the namespace's own. Name the namespace itself, or leave the namespace empty."
        );
        assert_eq!(
            refusal(check("Namespace", "Shop", "")),
            "Shop is not a namespace's name. Write it as Kubernetes does: lowercase letters, digits and hyphens, at most 63 characters."
        );
        assert_eq!(
            refusal(check("Job", "nightly", "")),
            "Choose the namespace the Job is in."
        );
    }

    #[test]
    fn only_a_clusters_settings_make_its_summary_due() {
        let cluster = Uuid::new_v4();
        let settings = vec![
            Map::from_iter([
                ("resourceType".to_string(), json!("KubernetesCluster")),
                ("resourceId".to_string(), json!(cluster.to_string())),
            ]),
            Map::from_iter([
                ("resourceType".to_string(), json!("DockerHost")),
                ("resourceId".to_string(), json!(Uuid::new_v4().to_string())),
            ]),
        ];
        assert_eq!(cluster_ids(&settings), vec![cluster]);
    }
}
