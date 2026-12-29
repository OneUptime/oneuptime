//! Guard ensuring project balance columns (`smsOrCallCurrentBalanceInUSDCents`,
//! `aiCurrentBalanceInUSDCents`) are never overwritten by whole-row upserts or unlisted
//! non-atomic updates (Rust twin of Node's `BalanceWritesAreOneStatementGuard`, `#21830`).

use ou_db_pg::PlanType;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::state::{ProjectRecord, ProjectStore};
use sqlx::Row;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const BALANCE_COLUMNS: [&str; 2] = [
    r#""smsOrCallCurrentBalanceInUSDCents""#,
    r#""aiCurrentBalanceInUSDCents""#,
];

/// Production files permitted to write project balance columns via dedicated atomic delta
/// statements or `SELECT ... FOR UPDATE`-locked admin adjustments.
const ALLOWED_BALANCE_WRITER_FILES: [&str; 5] = [
    "rust/crates/ou-ai/src/store/pg.rs",
    "rust/crates/ou-notifications/src/project_messaging.rs",
    "rust/crates/ou-notifications/src/sms_or_call_auto_recharge.rs",
    "rust/crates/ou-domain-core/src/billing_projects/balance_and_invoices.rs",
    "rust/crates/ou-domain-core/src/pg_store/projects/mod.rs",
];

fn repo_root() -> Result<PathBuf, String> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("cannot resolve repo root from {}", manifest.display()))
}

fn is_test_only_path(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        if name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs") {
            return true;
        }
    }
    path.components().any(|c| c.as_os_str() == "tests")
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn find_unsafe_balance_writes(rel_path: &str, text: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let mut cfg_test_skip = false;
    let mut cfg_test_seen_brace = false;
    let mut cfg_test_depth: i32 = 0;

    for (idx, line) in text.lines().enumerate() {
        let lineno = idx + 1;
        let trimmed = line.trim();
        if trimmed.starts_with("#[cfg(test)]")
            || trimmed.starts_with(r#"#[cfg(any(test, feature = "test"#)
        {
            cfg_test_skip = true;
            cfg_test_seen_brace = false;
            cfg_test_depth = 0;
            continue;
        }
        if cfg_test_skip {
            if line.contains('{') || line.contains('}') {
                if line.contains('{') {
                    cfg_test_seen_brace = true;
                }
                let opens = i32::try_from(line.bytes().filter(|&b| b == b'{').count()).unwrap_or(0);
                let closes =
                    i32::try_from(line.bytes().filter(|&b| b == b'}').count()).unwrap_or(0);
                cfg_test_depth += opens - closes;
                if cfg_test_seen_brace && cfg_test_depth <= 0 {
                    cfg_test_skip = false;
                }
            } else if line.contains(';') && !cfg_test_seen_brace {
                cfg_test_skip = false;
            }
            continue;
        }
        if trimmed.starts_with("//") {
            continue;
        }

        for col in BALANCE_COLUMNS {
            let excluded_write = format!("{col} = EXCLUDED.{col}");
            if line.contains(&excluded_write) {
                violations.push(format!(
                    "{rel_path}:{lineno}: whole-row upsert overwrites {col} via EXCLUDED (clobbers concurrent charges)"
                ));
                continue;
            }
            let set_pattern = format!("{col} =");
            if line.contains(&set_pattern) && !ALLOWED_BALANCE_WRITER_FILES.contains(&rel_path) {
                violations.push(format!(
                    "{rel_path}:{lineno}: unlisted SQL write to {col} (must use atomic delta or an allowlisted locked balance writer)"
                ));
            }
        }
    }
    violations
}

#[test]
fn balance_write_scanner_catches_excluded_and_unlisted_writes() {
    let bad_upsert = r#"
        ON CONFLICT ("_id") DO UPDATE SET
            "smsOrCallCurrentBalanceInUSDCents" = EXCLUDED."smsOrCallCurrentBalanceInUSDCents"
    "#;
    assert!(
        !find_unsafe_balance_writes(
            "rust/crates/ou-domain-core/src/pg_store/projects/mod.rs",
            bad_upsert
        )
        .is_empty(),
        "EXCLUDED balance overwrite must fail even in an allowlisted file"
    );

    let bad_unlisted = r#"
        UPDATE "Project" SET "aiCurrentBalanceInUSDCents" = $2 WHERE "_id" = $1
    "#;
    assert!(
        !find_unsafe_balance_writes("rust/crates/ou-other/src/lib.rs", bad_unlisted).is_empty(),
        "unlisted SQL balance write must fail"
    );

    let ok_atomic = r#"
        UPDATE "Project" SET "aiCurrentBalanceInUSDCents" = "aiCurrentBalanceInUSDCents" - $1 WHERE "_id" = $2
    "#;
    assert!(
        find_unsafe_balance_writes("rust/crates/ou-ai/src/store/pg.rs", ok_atomic).is_empty(),
        "allowlisted atomic delta write must pass"
    );
}

#[test]
fn balance_writes_are_one_statement_guard() -> Result<(), String> {
    let root = repo_root()?;
    let mut scan_roots = vec![root.join("rust/crates")];
    let ee_root = root.join("ee/Rust");
    if ee_root.is_dir() {
        scan_roots.push(ee_root);
    }

    let mut violations = Vec::new();
    for base in scan_roots {
        let entries =
            fs::read_dir(&base).map_err(|e| format!("read_dir {}: {e}", base.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("entry: {e}"))?;
            let src_dir = entry.path().join("src");
            if !src_dir.is_dir() {
                continue;
            }
            let mut rs_files = Vec::new();
            collect_rs_files(&src_dir, &mut rs_files)?;
            rs_files.sort();
            for rs_file in rs_files {
                if is_test_only_path(&rs_file) {
                    continue;
                }
                let rel = rs_file
                    .strip_prefix(&root)
                    .map_err(|e| format!("strip_prefix: {e}"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                let text = fs::read_to_string(&rs_file)
                    .map_err(|e| format!("read {}: {e}", rs_file.display()))?;
                violations.extend(find_unsafe_balance_writes(&rel, &text));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Unsafe project balance SQL write(s) found:\n  {}",
        violations.join("\n  ")
    );
    Ok(())
}

#[tokio::test]
async fn upsert_project_never_clobbers_concurrent_balance_charges(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = PgCoreStore::new(pool.clone());
    let project_id = Uuid::new_v4();

    let mut project = ProjectRecord::new(project_id.to_string(), "Balance Guard Co");
    project.sms_or_call_balance_cents = 1000;
    project.ai_balance_cents = 2000;
    store.upsert_project(project).await?;

    // Snapshot a stale project copy, then charge both balances concurrently in PostgreSQL.
    let mut stale = store
        .get_project(&project_id.to_string())
        .await?
        .ok_or("project missing")?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "smsOrCallCurrentBalanceInUSDCents" = "smsOrCallCurrentBalanceInUSDCents" - 250,
               "aiCurrentBalanceInUSDCents" = "aiCurrentBalanceInUSDCents" - 400
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Upserting the stale copy updates metadata (plan) without clobbering concurrent charges.
    stale.plan = PlanType::Scale;
    store.upsert_project(stale).await?;

    let row = sqlx::query(
        r#"SELECT "planName", "smsOrCallCurrentBalanceInUSDCents", "aiCurrentBalanceInUSDCents"
           FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("planName")?, "Scale");
    assert_eq!(
        row.try_get::<i32, _>("smsOrCallCurrentBalanceInUSDCents")?,
        750,
        "upsert_project must not clobber concurrent SMS/call balance charges"
    );
    assert_eq!(
        row.try_get::<i32, _>("aiCurrentBalanceInUSDCents")?,
        1600,
        "upsert_project must not clobber concurrent AI balance charges"
    );
    Ok(())
}
