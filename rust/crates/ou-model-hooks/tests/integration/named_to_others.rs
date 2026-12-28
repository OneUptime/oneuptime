//! A title, a description, a root cause or a custom field of an incident, an alert or an episode
//! is told to others only by a place that knows whether the record is private: it reads
//! `isPrivate` beside them, and asks `told_to_others` what it may say (#18807). The other places
//! that read one are listed here, each with who reads what it makes of it.

use super::support::TestResult;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const KINDS: [&str; 4] = ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"];
const FIELDS: [&str; 4] = ["title", "description", "rootCause", "customFields"];

/// It says it on the record's own pages, in its own channels or in its own runs of OneUptime AI.
const ITS_OWN: &str = "the record's own";
/// Its readers were found to be allowed to read the record.
const ITS_READERS: &str = "its readers";
/// Its owners are told, or the people paged about it.
const ITS_PEOPLE: &str = "its owners and who is paged";
/// It works on it, and tells nobody.
const NOBODY: &str = "nobody";

/// The files with a statement that reads one of [`FIELDS`] and not `isPrivate`, and who is told.
const READ_WITHOUT_ASKING: [(&str, &str); 39] = [
    ("ou-ai-eval/src/replay.rs", ITS_OWN),
    ("ou-ai/src/ai_rules.rs", NOBODY),
    ("ou-ai/src/auto_remediation/chat_actions.rs", ITS_OWN),
    ("ou-ai/src/auto_remediation/plan_runner.rs", ITS_OWN),
    ("ou-ai/src/investigation_engine.rs", ITS_OWN),
    ("ou-ai/src/investigation_thread.rs", ITS_READERS),
    ("ou-ai/src/toolbox/data_obs_and_rules.rs", ITS_READERS),
    ("ou-db-pg/src/service/media_and_files.rs", NOBODY),
    (
        "ou-domain-core/src/network_inventory/ai_logs_insights.rs",
        ITS_READERS,
    ),
    ("ou-domain-core/src/pg_store/settings.rs", NOBODY),
    ("ou-domain-incidents/src/domain_jobs/mod.rs", ITS_PEOPLE),
    ("ou-domain-incidents/src/draft_context.rs", ITS_READERS),
    ("ou-domain-incidents/src/grouping/pg_helpers.rs", ITS_OWN),
    (
        "ou-domain-incidents/src/hooks/feeds/episode_members.rs",
        ITS_OWN,
    ),
    ("ou-domain-incidents/src/live_ai.rs", ITS_READERS),
    (
        "ou-domain-incidents/src/live_notifications/loading.rs",
        ITS_PEOPLE,
    ),
    ("ou-domain-incidents/src/owner_reminders.rs", ITS_PEOPLE),
    ("ou-domain-incidents/src/pg/oncall/rows.rs", ITS_PEOPLE),
    ("ou-domain-incidents/src/policy_runs/ai_holds.rs", ITS_OWN),
    (
        "ou-domain-incidents/src/policy_runs/run_message/reading.rs",
        ITS_OWN,
    ),
    (
        "ou-domain-incidents/src/policy_runs/user_on_call_pending/mod.rs",
        ITS_PEOPLE,
    ),
    ("ou-domain-incidents/src/postmortem_drafts.rs", ITS_OWN),
    ("ou-domain-incidents/src/record_on_call/rules.rs", NOBODY),
    ("ou-domain-incidents/src/rules/label_privacy.rs", NOBODY),
    ("ou-domain-incidents/src/rules/mod.rs", NOBODY),
    ("ou-domain-incidents/src/rules/owner_runbook.rs", NOBODY),
    ("ou-domain-incidents/src/sla_breach_notice.rs", ITS_PEOPLE),
    (
        "ou-domain-platform/src/security_automatic_response/owners.rs",
        ITS_PEOPLE,
    ),
    (
        "ou-domain-platform/src/security_user_erasure/records.rs",
        NOBODY,
    ),
    (
        "ou-model-hooks/src/wave4_defaults_and_checks/custom_field_mapping.rs",
        NOBODY,
    ),
    (
        "ou-notifications/src/router/user_routes/subscriber_preview/incident.rs",
        ITS_READERS,
    ),
    // It asks: whether the record is private stands in a column that is written in.
    ("ou-telemetry/src/measurements.rs", NOBODY),
    ("ou-workers/src/executors/incidents.rs", ITS_OWN),
    ("ou-workers/src/executors/owner_added.rs", ITS_PEOPLE),
    (
        "ou-workers/src/executors/owner_event_words/episodes.rs",
        ITS_PEOPLE,
    ),
    (
        "ou-workers/src/executors/owner_event_words/incidents_and_alerts.rs",
        ITS_PEOPLE,
    ),
    (
        "ou-workers/src/executors/owner_notifications.rs",
        ITS_PEOPLE,
    ),
    (
        "ou-workers/src/executors/postmortem_mentions.rs",
        ITS_READERS,
    ),
    ("ou-workers/src/user_notifications/service.rs", ITS_PEOPLE),
];

/// The production code of every crate, by its path among them.
fn sources() -> TestResult<BTreeMap<String, String>> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut folders = Vec::new();
    for entry in std::fs::read_dir(&crates)? {
        folders.push(entry?.path().join("src"));
    }
    let mut sources = BTreeMap::new();
    while let Some(folder) = folders.pop() {
        if !folder.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&folder)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if path.is_dir() {
                if name != "tests" {
                    folders.push(path);
                }
            } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
                let text = std::fs::read_to_string(&path)?;
                let production = text.split("#[cfg(test)]\nmod tests").next();
                let path = path.strip_prefix(&crates)?.to_string_lossy();
                sources.insert(
                    path.replace('\\', "/"),
                    production.unwrap_or_default().to_string(),
                );
            }
        }
    }
    assert!(
        sources.len() > 1_000,
        "the crates are not beside this one: {} files",
        sources.len()
    );
    Ok(sources)
}

/// The statements of `source`, which stand between `r#"` and `"#`, and the code around them.
fn statements_and_code(source: &str) -> (Vec<&str>, String) {
    let mut parts = source.split("r#\"");
    let mut code = parts.next().unwrap_or_default().to_string();
    let mut statements = Vec::new();
    for part in parts {
        let (statement, after) = part.split_once("\"#").unwrap_or((part, ""));
        statements.push(statement);
        code.push_str(after);
    }
    (statements, code)
}

/// Whether `source` has a statement that reads a field of one of [`KINDS`], by its name or by one
/// that is written in, and not whether the record is private.
fn reads_without_asking(source: &str) -> bool {
    let (statements, code) = statements_and_code(source);
    let writes_one_in = KINDS
        .iter()
        .any(|kind| code.contains(&format!("\"{kind}\"")));
    statements.into_iter().any(|statement| {
        let words: BTreeSet<&str> = statement
            .split(|letter: char| !letter.is_ascii_alphanumeric())
            .collect();
        let is_read = |table: &str| {
            ["FROM", "JOIN"]
                .iter()
                .any(|read| statement.contains(&format!("{read} \"{table}")))
        };
        let is_of_a_kind = KINDS.iter().any(|kind| is_read(&format!("{kind}\"")));
        (is_of_a_kind || (writes_one_in && is_read("{")))
            && FIELDS.iter().any(|field| words.contains(field))
            && !words.contains("isPrivate")
    })
}

#[test]
fn what_is_read_of_a_record_is_told_to_others_only_when_it_is_not_private() -> TestResult {
    let listed = BTreeMap::from(READ_WITHOUT_ASKING);
    assert_eq!(listed.len(), READ_WITHOUT_ASKING.len(), "one stands twice");
    let unlisted: Vec<String> = sources()?
        .into_iter()
        .filter(|(path, source)| {
            !listed.contains_key(path.as_str()) && reads_without_asking(source)
        })
        .map(|(path, _)| path)
        .collect();
    assert!(
        unlisted.is_empty(),
        "these read a title, a description, a root cause or a custom field of an incident, an alert or an episode, and not whether it is private: {unlisted:#?}\n\
         Read \"isPrivate\" beside it and ask `ou_model_hooks::told_to_others` what others may be told, or list the file here with who reads what it makes of it."
    );
    Ok(())
}

#[test]
fn a_statement_that_does_not_read_whether_a_record_is_private_is_found() {
    let by_name = r##"let sql = r#"SELECT i."title" FROM "Incident" i"#;"##;
    let written_in = r##"let table = "Alert"; format!(r#"SELECT "rootCause" FROM "{table}""#)"##;
    for source in [by_name, written_in] {
        assert!(reads_without_asking(source), "{source}");
    }
    for source in [
        r##"r#"SELECT i."title", i."isPrivate" FROM "Incident" i"#"##,
        r##"r#"SELECT i."incidentNumber" FROM "Incident" i"#"##,
        r##"r#"SELECT m."title" FROM "ScheduledMaintenance" m"#"##,
        r##"let table = "Monitor"; format!(r#"SELECT "description" FROM "{table}""#)"##,
    ] {
        assert!(!reads_without_asking(source), "{source}");
    }
}
