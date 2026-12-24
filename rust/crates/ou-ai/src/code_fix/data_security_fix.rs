//! What a Runner is told when it starts a fix of Data Security (the two branches of Node's
//! `get-instrumentation-task-details`): the request a person confirmed is its task, and the
//! folder of the files it names is where it starts.

use crate::AiError;
use ou_code_host::task_type::CodeFixTaskType;
use serde_json::Value;

/// A fix of Data Security, as its task keeps it.
#[derive(Debug, Clone)]
pub(crate) struct DataSecurityFix<'a> {
    /// The field the Runner reads the whole fix from.
    pub(crate) field: &'static str,
    /// The whole fix.
    pub(crate) fix: &'a Value,
    /// What the fix is about: infrastructure code, or a service's.
    pub(crate) subject_type: &'static str,
    /// The fix in a few words.
    pub(crate) title: &'a str,
    /// What the agent is asked to do. It was redacted when it was written.
    pub(crate) request: &'a str,
    /// The service that writes the data.
    pub(crate) service_name: Option<&'a str>,
    /// The files, or the folder, that the fix names.
    pub(crate) paths: Vec<String>,
    /// The folder it starts in; none for the repository's root.
    pub(crate) folder: Option<String>,
    /// Why it works in its repository.
    pub(crate) evidence: String,
    /// What the run ends with when the repository is gone.
    pub(crate) repository_gone: &'static str,
}

impl<'a> DataSecurityFix<'a> {
    /// The fix that a task of `recipe` was started with.
    pub(crate) fn read(
        recipe: CodeFixTaskType,
        task_context: Option<&'a Value>,
    ) -> Result<Self, AiError> {
        let is_infrastructure = recipe == CodeFixTaskType::FixInfrastructureCode;
        let field = if is_infrastructure {
            "infrastructureFix"
        } else {
            "telemetryLeakFix"
        };
        let nothing_stored = || {
            AiError::BadData(
                if is_infrastructure {
                    "This infrastructure fix has no stored request: the task has nothing to work from."
                } else {
                    "This telemetry fix has no stored request: the task has nothing to work from."
                }
                .to_string(),
            )
        };
        let fix = task_context
            .and_then(|context| context.get(field))
            .ok_or_else(nothing_stored)?;
        let text = |key: &str| {
            fix.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let request = text("request").ok_or_else(nothing_stored)?;
        let title = text("title").unwrap_or("Fix Data Security issues");
        Ok(if is_infrastructure {
            let paths: Vec<String> = fix
                .get("paths")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            Self {
                field,
                fix,
                subject_type: "infrastructure",
                title,
                request,
                service_name: None,
                folder: folder_of(&paths),
                paths,
                evidence: format!(
                    "The repository a person confirmed for the fix of {}.",
                    text("cause").unwrap_or("these issues")
                ),
                repository_gone: "The repository this fix was asked in is no longer connected to the project. Connect it again in Code, then ask for the fix again from the Issues list.",
            }
        } else {
            let folder = text("folder").map(str::to_string);
            Self {
                field,
                fix,
                subject_type: "service",
                title,
                request,
                service_name: text("serviceName"),
                paths: folder.iter().cloned().collect(),
                folder,
                evidence: format!(
                    "The repository {}'s leaks are written in.",
                    text("serviceName").unwrap_or("the service")
                ),
                repository_gone: "The repository this fix was asked in is no longer connected to the project. Connect it again in Code, then ask for the fix again with Fix with AI on one of the service's issues.",
            }
        })
    }
}

/// The deepest folder that all of `paths` are in; none for the repository's root
/// (Node's `getInfrastructureFixFolder`).
fn folder_of(paths: &[String]) -> Option<String> {
    let folders = paths.iter().map(|path| {
        let mut parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        parts.pop();
        parts
    });
    let shared = folders.reduce(|shared, folder| {
        shared
            .into_iter()
            .zip(folder)
            .take_while(|(one, other)| one == other)
            .map(|(part, _)| part)
            .collect()
    })?;
    (!shared.is_empty()).then(|| shared.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_fix_starts_in_the_deepest_folder_all_its_files_are_in() {
        let folder =
            |paths: &[&str]| folder_of(&paths.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(
            folder(&["infra/storage/main.tf"]).as_deref(),
            Some("infra/storage")
        );
        assert_eq!(
            folder(&["infra/storage/main.tf", "infra/storage/logs/bucket.tf"]).as_deref(),
            Some("infra/storage")
        );
        assert_eq!(
            folder(&["infra/storage/main.tf", "infra/storages/main.tf"]).as_deref(),
            Some("infra")
        );
        // A file at the root, no file in common, and no file at all.
        assert_eq!(folder(&["infra/storage/main.tf", "main.tf"]), None);
        assert_eq!(folder(&["a/main.tf", "b/main.tf"]), None);
        assert_eq!(folder(&[]), None);
    }

    #[test]
    fn a_fix_without_its_request_has_nothing_to_work_from() {
        for (recipe, field) in [
            (CodeFixTaskType::FixInfrastructureCode, "infrastructureFix"),
            (
                CodeFixTaskType::FixSensitiveDataInTelemetry,
                "telemetryLeakFix",
            ),
        ] {
            for context in [
                None,
                Some(json!({})),
                Some(json!({ field: { "request": " " } })),
            ] {
                let read = DataSecurityFix::read(recipe, context.as_ref());
                assert!(
                    matches!(&read, Err(AiError::BadData(said)) if said.contains("has no stored request")),
                    "{read:?}"
                );
            }
        }
    }
}
