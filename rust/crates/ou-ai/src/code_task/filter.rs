//! Which code-fix runs a reader may read, for the Code pages' own statements: the rule
//! `ou_db_pg::ai_run_privacy` holds every read of OneUptime AI's runs to (Node's
//! `AIRunOutputReadFilter`: `getRunAboutSql`, `getReadableRunsSql`, `getCarriedRecordsSql`), read
//! off the reader's props. The conditions are written on the row aliased `alias`, their values
//! bound through the statement's [`ParamBinder`].

use ou_db_pg::ai_run_privacy::{self, AiRunReader};
use ou_db_pg::{DbError, InteractionProps, ParamBinder};

/// `getRunAboutSql`: what the run aliased `alias` must meet for `props` to read it - None when
/// nothing keeps a run from them.
pub(crate) fn run_about_sql(
    alias: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    ai_run_privacy::run_about_sql(alias, &AiRunReader::of(props), binder)
}

/// `getReadableRunsSql`: what a row naming a run in `key` must meet for `props` to read it -
/// it names none, or one they may read. None when nothing keeps a run from them.
pub(crate) fn readable_runs_sql(
    key: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    ai_run_privacy::readable_runs_sql(key, &AiRunReader::of(props), binder)
}

/// `getCarriedRecordsSql`: the records the row aliased `alias` carries are each one `props`
/// may read. None for a reader who sees every private record.
pub(crate) fn carried_records_sql(
    alias: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    ai_run_privacy::carried_records_sql(alias, &AiRunReader::of(props), binder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};

    fn member(project: &str, permissions: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps {
            user_id: Some("b9a0f0c4-8a39-4bd6-9d39-2d8f41a7f1a1".to_string()),
            tenant_id: Some(project.to_string()),
            ..InteractionProps::default()
        };
        props.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
        );
        props
    }

    const PROJECT: &str = "5b0b9b9e-3f1f-4a3d-9e0e-7f8b7a1c2d3e";

    #[test]
    fn root_reads_every_run() -> Result<(), DbError> {
        let mut binder = ParamBinder::new();
        let sql = run_about_sql("\"AIRun\"", &InteractionProps::root(), &mut binder)?;
        assert_eq!(sql, None);
        assert_eq!(
            readable_runs_sql("\"pr\".\"aiRunId\"", &InteractionProps::root(), &mut binder)?,
            None
        );
        assert_eq!(
            carried_records_sql("\"pr\"", &InteractionProps::root(), &mut binder)?,
            None
        );
        Ok(())
    }

    #[test]
    fn a_member_reads_runs_held_to_private_records_and_data_security() -> Result<(), DbError> {
        let props = member(PROJECT, vec![UserPermission::allow("ProjectMember")]);
        let mut binder = ParamBinder::new();
        let sql = run_about_sql("\"AIRun\"", &props, &mut binder)?.unwrap_or_default();
        for needle in [
            ".\"triggeredByIncidentId\" IS NULL",
            ".\"triggeredByAlertId\" IS NULL",
            "\"AutoRemediationSuggestion\"",
            ".\"carriedIncidentIds\" IS NULL",
            ".\"triggeredByDataSecurityIssueId\" IS NULL",
            "SELECT \"AIRun\".\"codeTaskId\" WHERE \"AIRun\".\"codeTaskId\" IS NOT NULL",
        ] {
            assert!(sql.contains(needle), "{needle} missing from {sql}");
        }
        let runs =
            readable_runs_sql("\"pr\".\"aiRunId\"", &props, &mut binder)?.unwrap_or_default();
        assert!(
            runs.starts_with("(\"pr\".\"aiRunId\" IS NULL OR ((SELECT 1 FROM \"AIRun\""),
            "{runs}"
        );
        let carried = carried_records_sql("\"pr\"", &props, &mut binder)?.unwrap_or_default();
        assert!(carried.contains("\"pr\".\"carriedAlertIds\""), "{carried}");
        Ok(())
    }

    #[test]
    fn a_project_admin_reads_private_records_and_every_data_security_issue() -> Result<(), DbError>
    {
        let props = member(PROJECT, vec![UserPermission::allow("ProjectAdmin")]);
        assert!(ai_run_privacy::reads_every_data_security_issue(&props));
        let mut binder = ParamBinder::new();
        assert_eq!(run_about_sql("\"AIRun\"", &props, &mut binder)?, None);
        assert_eq!(carried_records_sql("\"pr\"", &props, &mut binder)?, None);
        Ok(())
    }

    #[test]
    fn a_data_security_permission_held_to_labels_reads_no_issue() {
        let mut row = UserPermission::allow("SecurityViewer");
        row.label_ids = vec!["4c1f9d1e-1a2b-4c3d-8e9f-0a1b2c3d4e5f".to_string()];
        let props = member(PROJECT, vec![UserPermission::allow("ProjectMember"), row]);
        assert!(!ai_run_privacy::reads_every_data_security_issue(&props));
        let props = member(PROJECT, vec![UserPermission::allow("SecurityViewer")]);
        assert!(ai_run_privacy::reads_every_data_security_issue(&props));
    }
}
