//! What people are owed when an export of the audit log keeps failing (Node's `notifyFailure`): one
//! email after thirty minutes, and one a day before the first entry it has not sent is deleted. To
//! the project's owners, or for the instance's export to its master admins.

use super::store_and_export::{
    audit_export_destination, build_audit_export_failure_email, AuditExportFailureFacts,
    AuditExportFailureNotice,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::owed_notices::OwedNotice;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::EmailSendOptions;
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::catalog::JobDomain;
use ou_workers::cron::HandlerError;
use ou_workers::executors::finding_alerts::read_master_admins;
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{Notice, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

/// The email a run of failures is due, written down with the failure that makes it due. It goes
/// out as long as the export still fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FailingExport {
    pub(super) export_id: Uuid,
    pub(super) notice: AuditExportFailureNotice,
    pub(super) failing_since: DateTime<Utc>,
    /// When the oldest entry it has not sent was recorded.
    pub(super) oldest_unsent_at: Option<DateTime<Utc>>,
    /// When the first of the entries it has not sent is deleted.
    pub(super) entries_lost_at: Option<DateTime<Utc>>,
    pub(super) retention_in_days: i64,
}

impl FailingExport {
    /// The email, which people are owed once for a run of failures.
    pub(super) fn owed_once(&self) -> OwedNotice {
        let kind = match self.notice {
            AuditExportFailureNotice::Failing => "failing",
            AuditExportFailureNotice::LosingEntries => "losing-entries",
        };
        let since = self.failing_since.timestamp_micros();
        self.owed(format!("audit-export:{}:{kind}:{since}", self.export_id))
    }
}

#[async_trait]
impl Notice for FailingExport {
    const JOB: &'static str = "AuditLogExport:TellItFails";
    const DOMAIN: JobDomain = JobDomain::EnterpriseAudit;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        type FailingRow = (
            Option<String>,
            String,
            Option<String>,
            Option<Uuid>,
            Option<String>,
        );
        let export: Option<FailingRow> = sqlx::query_as(
            r#"SELECT export.name, export."destinationType", export."lastError",
                      export."projectId", project.name
               FROM "AuditLogExport" export
               LEFT JOIN "Project" project ON project._id = export."projectId"
               WHERE export._id = $1 AND export."failingSince" = $2 AND export."isEnabled"
                 AND export."deletedAt" IS NULL AND project."deletedAt" IS NULL"#,
        )
        .bind(self.export_id)
        .bind(self.failing_since)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let Some((name, destination, error, project_id, project_name)) = export else {
            return Ok(());
        };
        let email = build_audit_export_failure_email(&AuditExportFailureFacts {
            notice: self.notice,
            export_name: name.as_deref().unwrap_or_default(),
            destination_title: audit_export_destination(&destination).0,
            is_instance_export: project_id.is_none(),
            failing_since: self.failing_since,
            oldest_unsent_at: self.oldest_unsent_at,
            entries_lost_at: self.entries_lost_at,
            now: Utc::now(),
            error: error.as_deref().unwrap_or_default(),
            retention_in_days: self.retention_in_days,
        });
        let (host, base) = (deps.env.get_non_empty("HOST"), deps.public_base_url());
        let mut vars = email.vars(host.as_deref().unwrap_or_default());
        let mut envelope = EmailEnvelope {
            subject: email.subject,
            is_subject_literal: true,
            template_type: Some("AuditLogExportFailed.hbs".to_string()),
            ..EmailEnvelope::default()
        };
        if let Some(project_id) = project_id {
            let page = format!("{base}/dashboard/{project_id}/settings/audit-logs/export");
            let reason = format!(
                "You are receiving this email because you are an owner of the project {}, which exports its audit log.",
                project_name.unwrap_or_default()
            );
            vars.insert("healthPageLink".to_string(), json!(page));
            vars.insert("reasonText".to_string(), json!(reason));
            envelope.vars = vars;
            return telling
                .email_each_project_owner(project_id, &envelope)
                .await;
        }
        // Node's `sendInstanceHealthNotificationToMasterAdmins`: no links without a host.
        let link = |link: String| json!(host.as_ref().map_or_else(String::new, |_| link));
        let page = format!("{base}/admin/settings/audit-log-export");
        vars.insert("healthPageLink".to_string(), link(page));
        vars.insert("homeURL".to_string(), link(base));
        envelope.vars = vars;
        for admin in read_master_admins(&deps.pool).await.map_err(failed)? {
            let options = EmailSendOptions {
                about: EmailAbout {
                    user_id: Some(admin.id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            let reader = format!("admin:{}", admin.id);
            telling
                .email(&reader, &admin.email, envelope.clone(), &options)
                .await;
        }
        Ok(())
    }
}
