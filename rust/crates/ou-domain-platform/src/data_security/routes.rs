//! Data Security's routes this server serves (of Node's `DataSecurityAPI.ts`, at `9d77202ce4e`):
//! its Overview, scanning or checking a store now, the record of processing and a person's
//! answer to one of its fields, what the record says of a store OneUptime declares, the groups of
//! issues one mistake made, Apply to similar on a finding, and compliance - the project's, and a
//! resource's own.

use super::ai::ai_input::AiInput;
use super::ai::audit_evidence::{
    draft_framework_audit_evidence, edit_framework_audit_evidence, read_framework,
    read_framework_audit_evidence, AuditEvidenceDesk,
};
use super::ai::call::Feature;
use super::ai::data_types::draft_data_type_from_sentence;
use super::ai::impact_assessment::{
    draft_impact_assessment_for_person, edit_impact_assessment_part, read_impact_assessment,
    ImpactAssessmentDesk,
};
use super::ai::plan::WorkRules;
use super::ai::record_draft::{draft_store_record, RecordDraftOutcome, RecordDraftRequest};
use super::audit_evidence::read_audit_evidence_period;
use super::compliance::ResourceRef;
use super::data_type_proposal::to_custom_data_type_form_values;
use super::declared_store_record::{describe, NOT_DECLARED, STORE_NOT_FOUND as UNREAD_STORE};
use super::impact_assessment::is_impact_assessment_part;
use super::issue_groups::{CodeFixState, IssueGroups};
use super::jobs::{
    get_store_read_account_ids, queue_connection_read, queue_evaluation, queue_store_scan,
};
use super::overview::overview;
use super::record_of_processing::{RecordField, RecordFieldAction};
use super::record_reader::RecordReader;
use super::record_writer::{apply_field_action, FieldPress};
use super::resource_compliance::{ResourceCompliance, RESOURCE_NOT_FOUND};
use super::scan_now::{scan_now_refusal, ScanFacts, ScanProbe};
use super::similar_findings::{apply_to_similar, list_similar};
use super::store_change_access::{assert_may_change, STORE_RECORD_CHANGE_REFUSED_MESSAGE};
use crate::security_data::{
    DESCRIBE_DATA_TYPE, DS_OPERATE, DS_OPERATE_BY_KEY, DS_READ, DS_READ_BY_KEY, DS_READ_ISSUES,
    DS_SIMILAR, DS_WORK_ISSUES,
};
use crate::security_data_hooks::compliance_catalog::is_data_store_resource_kind;
use crate::served_route::{ai_route, route, Call};
use crate::state::PlatformDomainState;
use axum::routing::post;
use axum::Router;
use ou_database_agent::js::{is_js_uuid, js_trim};
use ou_db_pg::trial_features::TrialHeldBackFeature;
use ou_db_pg::{find_table, DbError};
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

/// What a store that is not the project's answers.
const STORE_NOT_FOUND: &str = "Data store not found.";
/// What a press on a record's field that names no field, or no way to answer it, answers.
const RECORD_FIELD_UNREAD: &str = "Say which field of the record to change, and how: confirm its draft, write it, or take or keep a proposed change.";
/// What a resource route answers a request that names no kind of resource it knows
/// (`readResourceRequest`).
const RESOURCE_KIND_UNREAD: &str = "Name the kind of resource: a Kubernetes cluster, a Docker or Podman host, a database, a cloud resource or a service.";
/// What a resource route answers a request with no resource id (`readResourceRequest`).
const RESOURCE_ID_UNREAD: &str = "A valid resource ID is required.";

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// Verifies the caller may update `store_id` in `call.project_id`, enforcing `DataStore`
/// update permissions, label scope, owner scope, and blocks via `PgService`. Returns
/// `STORE_NOT_FOUND` when the store does not exist or falls outside the caller's label/owner scope.
async fn assert_updatable_store(call: &Call, store_id: Uuid) -> Result<(), DbError> {
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
    let mut select = serde_json::Map::new();
    select.insert("_id".to_string(), json!(true));
    select.insert("projectId".to_string(), json!(true));
    let row = call
        .service
        .find_one_updatable_by_id(table, store_id, &select, &call.props)
        .await?;
    let is_of_project = row
        .as_ref()
        .and_then(|row| row.get("projectId"))
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        == Some(call.project_id);
    if !is_of_project {
        return Err(DbError::BadData(STORE_NOT_FOUND.to_string()));
    }
    Ok(())
}

route!(
    /// `POST /data-security/overview`.
    read_overview,
    DS_READ_BY_KEY,
    |call| {
        // The reader's zone, which the page sends: the issue trend counts the reader's days.
        let timezone = call.body.get("timezone").and_then(Value::as_str);
        overview(
            &call.service,
            &call.pool,
            call.project_id,
            timezone,
            &call.props,
            &call.principal,
        )
        .await
    }
);

/// What decides whether the store of the path is scanned now.
async fn scan_facts(call: &Call, id: Uuid) -> Result<ScanFacts, DbError> {
    let row = sqlx::query(
        r#"SELECT s."kind", s."provider", s."isContentScanEnabled", s."isArchived", s."scanProbeId",
                  s."probeConnectionVariable", p."_id" AS "probeId", p."name" AS "probeName",
                  p."isGlobalProbe", p."projectId" AS "probeProjectId", p."connectionStatus",
                  COALESCE(d."isContentScanEnabled", true) AS "scansContent",
                  COALESCE(d."isTelemetryScanEnabled", true) AS "scansTelemetry"
           FROM "DataStore" s
           LEFT JOIN "Probe" p ON p."_id" = s."scanProbeId" AND p."deletedAt" IS NULL
           LEFT JOIN "DataSecuritySetting" d
             ON d."projectId" = s."projectId" AND d."deletedAt" IS NULL
           WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(call.project_id)
    .fetch_optional(&call.pool)
    .await
    .map_err(db)?;
    let Some(row) = row else {
        return Err(DbError::BadData(STORE_NOT_FOUND.to_string()));
    };
    let read = || -> Result<ScanFacts, sqlx::Error> {
        let probe = match row.try_get::<Option<Uuid>, _>("probeId")? {
            Some(_) => Some(ScanProbe {
                name: row
                    .try_get::<Option<String>, _>("probeName")?
                    .unwrap_or_default(),
                is_global: row.try_get::<Option<bool>, _>("isGlobalProbe")? == Some(true),
                project_id: row.try_get("probeProjectId")?,
                is_disconnected: row
                    .try_get::<Option<String>, _>("connectionStatus")?
                    .as_deref()
                    == Some("disconnected"),
            }),
            None => None,
        };
        Ok(ScanFacts {
            project_id: call.project_id,
            kind: row.try_get("kind")?,
            provider: row.try_get("provider")?,
            is_content_scan_enabled: row.try_get("isContentScanEnabled")?,
            is_archived: row.try_get("isArchived")?,
            probe_connection_variable: row.try_get("probeConnectionVariable")?,
            scan_probe: row
                .try_get::<Option<Uuid>, _>("scanProbeId")?
                .map(|_| probe),
            scans_content: row.try_get("scansContent")?,
            scans_telemetry: row.try_get("scansTelemetry")?,
        })
    };
    read().map_err(db)
}

route!(
    /// `POST /data-store/:id/scan-now`: the store's content, sampled now instead of at its next
    /// scheduled scan. Only what a claim would hand out is scanned: never a store whose scanning a
    /// person turned off, nor one nothing will scan.
    scan_store_now,
    DS_OPERATE_BY_KEY,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataSecurityScans)
            .await?;
        let id = call.path_id("Not found.")?;
        assert_updatable_store(&call, id).await?;
        let facts = scan_facts(&call, id).await?;
        if let Some(refusal) = scan_now_refusal(&facts) {
            return Err(DbError::BadData(refusal));
        }
        sqlx::query(
            r#"UPDATE "DataStore" SET "nextContentScanAt" = $2, "updatedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(call.now)
        .execute(&call.pool)
        .await
        .map_err(db)?;
        // A probe's store waits for its probe to ask: no worker scans it.
        if facts.scan_probe.is_none() {
            queue_store_scan(&call.pool, call.project_id, id).await;
        }
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-store/:id/check-now`: reads the store's cloud connection (scoped to the
    /// store's AWS account when applicable) and runs the project's checks now.
    check_store_now,
    DS_OPERATE_BY_KEY,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataSecurityScans)
            .await?;
        let id = call.path_id("Not found.")?;
        assert_updatable_store(&call, id).await?;
        let found = sqlx::query(
            r#"SELECT "cloudConnectionId", "provider", "cloudAccountNumber"
               FROM "DataStore"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(call.project_id)
        .fetch_optional(&call.pool)
        .await
        .map_err(db)?;
        let Some(row) = found else {
            return Err(DbError::BadData(STORE_NOT_FOUND.to_string()));
        };
        let conn_id: Option<Uuid> = row.try_get("cloudConnectionId").map_err(db)?;
        if let Some(cloud_connection_id) = conn_id {
            let provider: Option<String> = row.try_get("provider").map_err(db)?;
            let account_number: Option<String> = row.try_get("cloudAccountNumber").map_err(db)?;
            let scoped =
                get_store_read_account_ids(&[(provider.as_deref(), account_number.as_deref())]);
            queue_connection_read(
                &call.pool,
                call.project_id,
                cloud_connection_id,
                scoped.as_deref(),
            )
            .await;
        }
        queue_evaluation(&call.pool, call.project_id).await;
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-store/:id/declared`: what the record says of one store OneUptime declares, for
    /// its page (`getDeclaredStore`) - what it holds, why, for how long and who can read it. The
    /// store is read as the caller: one they may not read is one they are not told of.
    read_declared_store,
    DS_READ_BY_KEY,
    |call| {
        let id = call.path_id("Not found.")?;
        let table = find_table("DataStore")
            .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
        let mut query = serde_json::Map::new();
        query.insert("_id".to_string(), json!(id.to_string()));
        query.insert("projectId".to_string(), json!(call.project_id.to_string()));
        let mut select = serde_json::Map::new();
        for column in ["_id", "kind", "purpose", "retention"] {
            select.insert(column.to_string(), json!(true));
        }
        let found = call
            .service
            .find_by(table, query, Some(&select), None, 0, 1, &call.props, false)
            .await?;
        let Some(store) = found.rows.first() else {
            return Err(DbError::NotFound(UNREAD_STORE.to_string()));
        };
        let text = |column: &str| store.get(column).and_then(Value::as_str);
        describe(
            &call.pool,
            call.project_id,
            text("kind"),
            text("purpose"),
            text("retention"),
        )
        .await?
        .ok_or_else(|| DbError::BadData(NOT_DECLARED.to_string()))
    }
);

/// What the record reads with, for a call.
fn record_reader(call: &Call) -> RecordReader<'_> {
    RecordReader {
        service: &call.service,
        pool: &call.pool,
        clickhouse: call.clickhouse.as_ref(),
        dashboard: &call.dashboard,
    }
}

route!(
    /// `POST /data-security/record-of-processing` (#10398, #10375): the GDPR record of
    /// processing, of the stores the caller may read - or one of them, `{ dataStoreId }`, with
    /// the facts its drafts rest on.
    read_record_of_processing,
    DS_READ_BY_KEY,
    |call| {
        let data_store_id = call
            .body
            .get("dataStoreId")
            .and_then(Value::as_str)
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok());
        let record = record_reader(&call)
            .read(call.project_id, &call.props, data_store_id, call.now)
            .await?;
        serde_json::to_value(record).map_err(|error| DbError::Database(error.to_string()))
    }
);

route!(
    /// `POST /data-store/:id/record-field` (#10375): a field of a store's record, as a person
    /// answers it - confirm OneUptime AI's draft, write their own words, or take or keep a change
    /// proposed for a confirmed value. The column is written as the caller.
    apply_record_field,
    DS_OPERATE,
    |call| {
        let (Some(field), Some(action)) = (
            RecordField::read(call.body.get("field")),
            RecordFieldAction::read(call.body.get("action")),
        ) else {
            return Err(DbError::BadData(RECORD_FIELD_UNREAD.to_string()));
        };
        let data_store_id = call.path_id("Not found.")?;
        let row = apply_field_action(
            &record_reader(&call),
            &FieldPress {
                project_id: call.project_id,
                data_store_id,
                props: &call.props,
                field,
                action,
                written: call.body.get("value"),
                shown_drafted_at: call.body.get("shownDraftedAt").and_then(Value::as_str),
                now: call.now,
            },
        )
        .await?;
        Ok(json!({ "row": row }))
    }
);

/// `readResourceRequest`: the resource a resource route is asked about, `{ kind, id }` in its
/// body.
fn resource_of(body: &Value) -> Result<ResourceRef, DbError> {
    let Some(kind) = body
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| is_data_store_resource_kind(kind))
    else {
        return Err(DbError::BadData(RESOURCE_KIND_UNREAD.to_string()));
    };
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default();
    if !is_js_uuid(id) {
        return Err(DbError::BadData(RESOURCE_ID_UNREAD.to_string()));
    }
    Ok(ResourceRef::new(kind, id))
}

route!(
    /// `POST /data-security/compliance`: every framework, scored over the project's stores and
    /// their open issues, less what each store's resource turned off - and, for the reader, why
    /// and by whom, each resource named as they may see it (#9629).
    read_compliance,
    DS_READ_BY_KEY,
    |call| {
        ResourceCompliance {
            service: &call.service,
            pool: &call.pool,
        }
        .project_compliance(call.project_id, &call.props)
        .await
    }
);

route!(
    /// `POST /data-security/resource-scope` (#9547, #9555): the stores a resource's Data Security
    /// and Compliance pages show, and the ones whose compliance it owns. The resource is read as
    /// the caller: one they may not read is not found.
    read_resource_scope,
    DS_READ_BY_KEY,
    |call| {
        let resource = resource_of(&call.body)?;
        ResourceCompliance {
            service: &call.service,
            pool: &call.pool,
        }
        .scope(call.project_id, &resource, &call.props)
        .await?
        .ok_or_else(|| DbError::NotFound(RESOURCE_NOT_FOUND.to_string()))
    }
);

route!(
    /// `POST /data-security/resource-compliance`: a resource's Compliance page - every framework
    /// scored over its stores, with what is turned off where its compliance is set. The resource
    /// is read as the caller: one they may not read is not found.
    read_resource_compliance,
    DS_READ_BY_KEY,
    |call| {
        let resource = resource_of(&call.body)?;
        ResourceCompliance {
            service: &call.service,
            pool: &call.pool,
        }
        .compliance(call.project_id, &resource, &call.props)
        .await?
        .ok_or_else(|| DbError::NotFound(RESOURCE_NOT_FOUND.to_string()))
    }
);

route!(
    /// `POST /data-security/issue-groups` (#10370, #10739): the project's groups of issues one
    /// mistake made, for the Issues list's Group by cause - each as the caller may read it, cut
    /// down to the stores they may read for a reader held to labels; `{ groupIds }` asks for
    /// those groups whatever they hold.
    list_issue_groups,
    DS_READ_ISSUES,
    |call| {
        IssueGroups {
            service: &call.service,
            pool: &call.pool,
            fix_state: &CodeFixState {
                service: &call.service,
                pool: &call.pool,
            },
        }
        .list(
            call.project_id,
            &call.props,
            call.body.get("groupIds"),
            call.now,
        )
        .await
    }
);

route!(
    /// `POST /data-security/ai-input` (#10365): what OneUptime AI sees - whether the project's AI
    /// is on, the model each feature runs on (named to who may read the project's LLM providers)
    /// and, with `{ withExample: true }`, the exact input one issue would send (`issueId`, or the
    /// riskiest open one), to who may read it. A read, as the caller.
    read_ai_input,
    DS_READ,
    |call| {
        let issue_id = call
            .body
            .get("issueId")
            .and_then(Value::as_str)
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok());
        AiInput {
            service: &call.service,
            pool: &call.pool,
            code_tasks: call.code_tasks.as_deref(),
        }
        .read(
            call.project_id,
            &call.props,
            call.body.get("withExample") == Some(&Value::Bool(true)),
            issue_id,
            call.now,
        )
        .await
    }
);

route!(
    /// `POST /data-store-finding/:id/similar`: the undecided findings like the one a person
    /// decided, on the stores they may read, to apply the same decision to.
    list_similar_findings,
    DS_SIMILAR,
    |call| {
        Ok(
            list_similar(&call.service, &call.props, call.project_id, &call.id)
                .await?
                .to_json(),
        )
    }
);

route!(
    /// `POST /data-store-finding/:id/apply-to-similar`: the person's decision, made on each
    /// ticked finding still like it, undecided and readable, as their own update.
    apply_decision_to_similar_findings,
    DS_SIMILAR,
    |call| {
        apply_to_similar(
            &call.service,
            &call.props,
            call.project_id,
            &call.id,
            call.body.get("findingIds"),
        )
        .await
    }
);

/// What the impact assessment routes read/write with, for a call.
fn impact_assessment_desk(call: &Call) -> ImpactAssessmentDesk<'_> {
    ImpactAssessmentDesk {
        service: &call.service,
        pool: &call.pool,
        clickhouse: call.clickhouse.as_ref(),
        dashboard: &call.dashboard,
        code_tasks: call.code_tasks.as_deref(),
        project_id: call.project_id,
        now: call.now,
    }
}

/// What the audit evidence routes read/write with, for a call.
fn audit_evidence_desk(call: &Call) -> AuditEvidenceDesk<'_> {
    AuditEvidenceDesk {
        service: &call.service,
        pool: &call.pool,
        clickhouse: call.clickhouse.as_ref(),
        dashboard: &call.dashboard,
        project_id: call.project_id,
        now: call.now,
    }
}

ai_route!(
    /// `POST /data-store/:id/draft-record` (#10375): OneUptime AI's drafts of one store's record
    /// of processing when a person asks on Review Drafts.
    draft_store_record_route,
    DS_OPERATE,
    |call, llm| {
        let data_store_id = call.path_id("Not found.")?;
        // Caller's own read first: a store they may not read is not found.
        record_reader(&call)
            .read_row(call.project_id, &call.props, data_store_id, call.now)
            .await?;
        assert_may_change(
            &call.service,
            data_store_id,
            &call.props,
            STORE_RECORD_CHANGE_REFUSED_MESSAGE,
        )
        .await?;
        let outcome = draft_store_record(
            &call.service,
            &call.pool,
            llm.as_ref(),
            RecordDraftRequest {
                project_id: call.project_id,
                data_store_id,
                feature: Feature::DraftRecordOnRequest,
                user_id: call.props.user_id.as_deref(),
                force: call.body.get("force") == Some(&Value::Bool(true)),
                rules: &WorkRules::default(),
                namer: None,
                code_tasks: call.code_tasks.as_deref(),
                now: call.now,
            },
        )
        .await?;
        let row = record_reader(&call)
            .read_row(call.project_id, &call.props, data_store_id, call.now)
            .await?;
        Ok(match outcome {
            RecordDraftOutcome::Drafted {
                drafted_fields,
                proposed_fields,
            } => json!({
                "row": row,
                "draftedFields": drafted_fields,
                "proposedFields": proposed_fields,
            }),
            RecordDraftOutcome::Skipped(reason) => json!({
                "row": row,
                "draftedFields": [],
                "proposedFields": [],
                "nothingDraftedBecause": reason,
            }),
        })
    }
);

route!(
    /// `POST /data-store/:id/impact-assessment` (#10375): a store's data protection impact
    /// assessment, for who may read the store and its issues.
    read_store_impact_assessment_route,
    DS_READ_ISSUES,
    |call| {
        let data_store_id = call.path_id("Not found.")?;
        read_impact_assessment(&impact_assessment_desk(&call), data_store_id, &call.props).await
    }
);

ai_route!(
    /// `POST /data-store/:id/impact-assessment/draft` (#10375): OneUptime AI drafts unedited
    /// parts of a store's impact assessment when a person asks.
    draft_store_impact_assessment_route,
    DS_OPERATE,
    |call, llm| {
        let data_store_id = call.path_id("Not found.")?;
        draft_impact_assessment_for_person(
            &impact_assessment_desk(&call),
            llm.as_ref(),
            data_store_id,
            &call.props,
        )
        .await
    }
);

route!(
    /// `POST /data-store/:id/impact-assessment/edit` (#10375): one part of a store's impact
    /// assessment saved in a person's own words (`{ part, markdown }`).
    edit_store_impact_assessment_route,
    DS_OPERATE,
    |call| {
        let part = call
            .body
            .get("part")
            .and_then(Value::as_str)
            .filter(|part| is_impact_assessment_part(part));
        let markdown = call.body.get("markdown").and_then(Value::as_str);
        let (Some(part), Some(markdown)) = (part, markdown) else {
            return Err(DbError::BadData(
                "Say which part of the assessment to save, and its words.".to_string(),
            ));
        };
        let data_store_id = call.path_id("Not found.")?;
        edit_impact_assessment_part(
            &impact_assessment_desk(&call),
            data_store_id,
            &call.props,
            part,
            markdown,
        )
        .await
    }
);

route!(
    /// `POST /data-security/audit-evidence` (#10375): a framework's audit evidence over a period
    /// (`{ framework, periodInDays }`).
    read_audit_evidence_route,
    DS_READ_ISSUES,
    |call| {
        let framework = read_framework(call.body.get("framework"))?;
        let period = read_audit_evidence_period(call.body.get("periodInDays"));
        read_framework_audit_evidence(&audit_evidence_desk(&call), framework, period, &call.props)
            .await
    }
);

ai_route!(
    /// `POST /data-security/audit-evidence/draft` (#10375): OneUptime AI drafts unedited
    /// requirement paragraphs of a framework's audit evidence.
    draft_audit_evidence_route,
    DS_WORK_ISSUES,
    |call, llm| {
        let framework = read_framework(call.body.get("framework"))?;
        let period = read_audit_evidence_period(call.body.get("periodInDays"));
        draft_framework_audit_evidence(
            &audit_evidence_desk(&call),
            llm.as_ref(),
            framework,
            period,
            &call.props,
        )
        .await
    }
);

route!(
    /// `POST /data-security/audit-evidence/edit` (#10375): one requirement's paragraph saved in a
    /// person's own words (`{ framework, periodInDays, requirement, text }`).
    edit_audit_evidence_route,
    DS_WORK_ISSUES,
    |call| {
        let requirement = call.body.get("requirement").and_then(Value::as_str);
        let text = call.body.get("text").and_then(Value::as_str);
        let (Some(requirement), Some(text)) = (requirement, text) else {
            return Err(DbError::BadData(
                "Say which requirement's paragraph to save, and its words.".to_string(),
            ));
        };
        let framework = read_framework(call.body.get("framework"))?;
        let period = read_audit_evidence_period(call.body.get("periodInDays"));
        edit_framework_audit_evidence(
            &audit_evidence_desk(&call),
            framework,
            period,
            requirement,
            text,
            &call.props,
        )
        .await
    }
);

ai_route!(
    /// `POST /data-security-custom-data-type/draft-with-ai` (#10371): OneUptime AI drafts a custom
    /// data type from a sentence and example shapes without saving it.
    draft_custom_data_type_with_ai_route,
    DESCRIBE_DATA_TYPE,
    |call, llm| {
        let described = draft_data_type_from_sentence(
            &call.pool,
            llm.as_ref(),
            call.project_id,
            call.props.user_id.as_deref(),
            call.body.get("sentence"),
            call.body.get("exampleShapes"),
        )
        .await?;
        Ok(json!({
            "dataType": to_custom_data_type_form_values(&described.draft),
            "reason": described.reason,
        }))
    }
);

/// The routes this server serves of Data Security's.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/data-security/overview", post(read_overview))
        .route("/data-store/{id}/scan-now", post(scan_store_now))
        .route("/data-store/{id}/check-now", post(check_store_now))
        .route(
            "/data-store-finding/{id}/similar",
            post(list_similar_findings),
        )
        .route(
            "/data-store-finding/{id}/apply-to-similar",
            post(apply_decision_to_similar_findings),
        )
        .route("/data-store/{id}/declared", post(read_declared_store))
        .route(
            "/data-security/record-of-processing",
            post(read_record_of_processing),
        )
        .route("/data-store/{id}/record-field", post(apply_record_field))
        .route(
            "/data-store/{id}/draft-record",
            post(draft_store_record_route),
        )
        .route(
            "/data-store/{id}/impact-assessment",
            post(read_store_impact_assessment_route),
        )
        .route(
            "/data-store/{id}/impact-assessment/draft",
            post(draft_store_impact_assessment_route),
        )
        .route(
            "/data-store/{id}/impact-assessment/edit",
            post(edit_store_impact_assessment_route),
        )
        .route(
            "/data-security/audit-evidence",
            post(read_audit_evidence_route),
        )
        .route(
            "/data-security/audit-evidence/draft",
            post(draft_audit_evidence_route),
        )
        .route(
            "/data-security/audit-evidence/edit",
            post(edit_audit_evidence_route),
        )
        .route(
            "/data-security-custom-data-type/draft-with-ai",
            post(draft_custom_data_type_with_ai_route),
        )
        .route("/data-security/issue-groups", post(list_issue_groups))
        .route("/data-security/ai-input", post(read_ai_input))
        .route("/data-security/compliance", post(read_compliance))
        .route("/data-security/resource-scope", post(read_resource_scope))
        .route(
            "/data-security/resource-compliance",
            post(read_resource_compliance),
        )
}
