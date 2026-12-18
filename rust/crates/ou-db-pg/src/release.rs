//! This release's own PostgreSQL schema migrations, applied after the frozen
//! baseline (`baseline/`): what `oneuptime migrate` applies, and what every
//! test database holds ([`crate::testing`]), so a column a migration adds is
//! there for the tests that read it.

use crate::SqlMigration;

/// Ordered registry of PostgreSQL schema migrations owned by the Rust server
/// and applied after the frozen baseline (`rust/crates/ou-db-pg/baseline/`).
///
/// Each migration is recorded in `ou_schema_migrations`, checked against
/// [`crate::validate_online_ddl`], and applied under the PostgreSQL schema
/// migration advisory lock. Append new migrations here in ascending
/// millisecond-timestamp order; see `Docs/migrations/README.md`.
pub fn rust_schema_migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
            timestamp: 1_809_354_000_000,
            name: "AddGlobalConfigBlockedEmailDomains".to_string(),
            sql: include_str!("../migrations/1809354000000-AddGlobalConfigBlockedEmailDomains.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_354_500_000,
            name: "DatabaseServerDiscoverySourceAsNode".to_string(),
            sql: include_str!(
                "../migrations/1809354500000-DatabaseServerDiscoverySourceAsNode.sql"
            )
            .to_string(),
            non_transactional: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn rust_schema_migrations_are_ordered_unique_and_online_ddl_safe() {
        let migrations = rust_schema_migrations();
        let mut seen = BTreeSet::new();
        let mut last_ts = i64::MIN;
        for migration in &migrations {
            assert!(
                !migration.name.trim().is_empty(),
                "migration name must not be empty"
            );
            assert!(
                seen.insert(migration.name.as_str()),
                "duplicate Rust schema migration name: {}",
                migration.name
            );
            assert!(
                migration.timestamp >= last_ts,
                "Rust schema migration {} ({}) is out of timestamp order (previous {last_ts})",
                migration.name,
                migration.timestamp
            );
            last_ts = migration.timestamp;
            let violations = crate::validate_online_ddl(&migration.sql);
            assert!(
                violations.is_empty(),
                "Rust schema migration {} violates OnlineDdl rules: {violations:?}",
                migration.name
            );
        }
    }

    /// Every SQL file in `migrations/` is applied: by the baseline, as one
    /// of the Node release's last migrations it holds, or by this registry.
    #[test]
    fn every_migration_file_is_applied() -> Result<(), Box<dyn std::error::Error>> {
        let registered: BTreeSet<String> = rust_schema_migrations()
            .iter()
            .map(|migration| format!("{}-{}.sql", migration.timestamp, migration.name))
            .collect();
        let bridged: BTreeSet<String> = crate::baseline::BRIDGE_TYPEORM_MIGRATIONS
            .iter()
            .map(|bridge| {
                let name = bridge.name.trim_end_matches(|c: char| c.is_ascii_digit());
                format!("{}-{name}.sql", bridge.timestamp)
            })
            .collect();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut unapplied = Vec::new();
        for file in std::fs::read_dir(folder)? {
            let name = file?.file_name().to_string_lossy().into_owned();
            if !registered.contains(&name) && !bridged.contains(&name) {
                unapplied.push(name);
            }
        }
        assert_eq!(unapplied, Vec::<String>::new());
        Ok(())
    }
}
