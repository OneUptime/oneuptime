//! Whether somebody may change a record is asked in two steps: `RbacEngine` weighs the table, the
//! columns, and the labels and owners a permission is limited to; the data layer adds the rule
//! for private records, in its own writes and in the questions it answers beforehand. Whoever
//! asks the first step outside the data layer, and writes as OneUptime then, asks the second too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Where the first step is asked outside the data layer, and what asks the second there.
const ASK_ABOUT_THE_RECORD_TOO: [(&str, &str); 6] = [
    (
        "rust/crates/ou-analytics-api/src/telemetry_exception_api/merge_summary.rs",
        "find_one_updatable_by_id",
    ),
    (
        "rust/crates/ou-domain-core/src/users/api_keys.rs",
        "find_one_updatable_by_id",
    ),
    (
        "rust/crates/ou-domain-platform/src/status_page_test_report.rs",
        "find_rows_and_hold_update_to_them",
    ),
    (
        "rust/crates/ou-notifications/src/chat_members.rs",
        "find_one_updatable_by_id",
    ),
    (
        "rust/crates/ou-realtime/src/provider.rs",
        "find_one_updatable_by_id",
    ),
    (
        "rust/crates/ou-runbook/src/linked_records.rs",
        "find_one_updatable_by_id",
    ),
];

/// Where nothing is written as OneUptime after it.
const WRITE_NOTHING_THEMSELVES: [&str; 3] = [
    // Tells what still uses a record, before it is archived or deleted.
    "rust/crates/ou-base-api/src/router/handlers.rs",
    // Asks about reads only.
    "rust/crates/ou-domain-platform/src/caller_guard.rs",
    // A hook of the caller's own update, which the data layer holds to the record.
    "rust/crates/ou-model-hooks/src/resource_defaults/subscriber_notifications.rs",
];

/// The repository's folder.
fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// The Rust sources under `folder`, without its tests.
fn sources(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if !["target", "tests", "ou-db-pg"].contains(&name) {
                sources(&path, found)?;
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            found.push(path);
        }
    }
    Ok(())
}

/// Whether `code` asks `RbacEngine` about an update or a delete: the check of an update, or the
/// check of any request that does not say it is a read.
fn asks_about_a_change(code: &str) -> bool {
    let mut other_requests = code
        .split("check_query_permissions(")
        .skip(1)
        .map(arguments)
        .filter(|arguments| !arguments.contains("DatabaseRequestType::Read"));
    code.contains("check_update_permission(") || other_requests.next().is_some()
}

/// What `rest`, the text behind a call's opening parenthesis, holds up to its closing one.
fn arguments(rest: &str) -> &str {
    let mut open = 1_usize;
    for (at, byte) in rest.bytes().enumerate() {
        match byte {
            b'(' => open += 1,
            b')' => open -= 1,
            _ => {}
        }
        if open == 0 {
            return &rest[..at];
        }
    }
    rest
}

#[test]
fn whoever_checks_a_change_outside_the_data_layer_asks_about_the_record_too() -> TestResult {
    let repository = repository();
    let mut files = Vec::new();
    for folder in ["rust/crates", "rust/bins", "ee/Rust"] {
        let folder = repository.join(folder);
        if folder.is_dir() {
            sources(&folder, &mut files)?;
        }
    }
    let mut asking = BTreeMap::new();
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        let code = text.split("#[cfg(test)]\nmod tests").next();
        let code = code.unwrap_or_default().to_string();
        if asks_about_a_change(&code) {
            let path = file.strip_prefix(&repository)?;
            asking.insert(path.to_string_lossy().replace('\\', "/"), code);
        }
    }

    for (path, question) in ASK_ABOUT_THE_RECORD_TOO {
        let code = asking
            .remove(path)
            .ok_or_else(|| format!("{path} asks about no change any more: take it off the list"))?;
        assert!(code.contains(&format!("{question}(")), "{path}: {question}");
    }
    for path in WRITE_NOTHING_THEMSELVES {
        asking
            .remove(path)
            .ok_or_else(|| format!("{path} asks about no change any more: take it off the list"))?;
    }
    assert!(
        asking.is_empty(),
        "RbacEngine knows nothing of private records. Ask PgService::find_one_updatable_by_id or \
         find_one_deletable_by_id too before writing as OneUptime, then add the file to the \
         list: {:?}",
        asking.keys()
    );
    Ok(())
}
