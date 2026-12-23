//! A Data Security AI rule (`Types/DataSecurity/DataSecurityAi.ts`): what OneUptime AI does with
//! the Data Security issues it matches, in four columns of its own - analyze, contain, fix, judge -
//! and what its conditions may hold (`DataSecurityAiRuleConditions.ts`).

use super::{conditions, given, join_with_or, refused};
use crate::js;
use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Value};

/// The `triggerEntityType` of these rules.
pub(super) const SIGNAL: &str = "DataSecurityIssue";

const OFF: &str = "Off";
const SUGGEST: &str = "Suggest";
const WITHOUT_ASKING: &str = "WithoutAsking";

/// One kind of work OneUptime AI does with an issue.
pub(super) struct Work {
    /// The column that says how far it goes on its own.
    pub(super) column: &'static str,
    title: &'static str,
    /// What a rule that does not say does.
    unless_said: &'static str,
    answers: &'static [&'static str],
}

const ANSWERS: &[&str] = &[OFF, SUGGEST, WITHOUT_ASKING];

/// Every kind, in the order the rule's form asks them.
pub(super) const WORKS: [Work; 4] = [
    Work {
        column: "dataSecurityAnalyze",
        title: "Data Security: Analyze",
        unless_said: WITHOUT_ASKING,
        // An analysis changes nothing, so there is nothing to approve.
        answers: &[OFF, WITHOUT_ASKING],
    },
    Work {
        column: "dataSecurityContain",
        title: "Data Security: Contain",
        unless_said: SUGGEST,
        answers: ANSWERS,
    },
    Work {
        column: "dataSecurityFix",
        title: "Data Security: Fix",
        unless_said: SUGGEST,
        answers: ANSWERS,
    },
    Work {
        column: "dataSecurityJudge",
        title: "Data Security: Judge",
        unless_said: SUGGEST,
        answers: ANSWERS,
    },
];

/// The most values one condition may hold.
const MOST_VALUES: usize = 100;
/// The longest a value may be, and how much of a refused one its refusal repeats.
const LONGEST_VALUE: usize = 100;

/// A condition that is a list of names Data Security uses.
struct NameList {
    column: &'static str,
    /// The names there are; none where any word will do.
    names: Option<&'static [&'static str]>,
    /// What a refusal says the names are, where they are too many to list.
    called: Option<&'static str>,
}

const NAME_LISTS: [NameList; 8] = [
    NameList {
        column: "dataSecurityChecks",
        names: Some(CHECKS),
        called: Some("the ids of Data Security's checks"),
    },
    NameList {
        column: "dataSecurityCheckGroups",
        names: Some(CHECK_GROUPS),
        called: None,
    },
    NameList {
        column: "dataSecuritySeverities",
        names: Some(&["Critical", "High", "Medium", "Low"]),
        called: None,
    },
    NameList {
        column: "dataStoreSensitivities",
        names: Some(&["Restricted", "Confidential", "Internal", "Public"]),
        called: None,
    },
    NameList {
        column: "dataStoreKinds",
        names: Some(STORE_KINDS),
        called: Some("the kinds of store Data Security finds"),
    },
    // A store's own word: aws, self-managed.
    NameList {
        column: "dataStoreProviders",
        names: None,
        called: None,
    },
    NameList {
        column: "dataStoreEnvironments",
        names: Some(&["Production", "Staging", "Development", "Test", "Unknown"]),
        called: None,
    },
    NameList {
        column: "dataCategories",
        names: Some(CATEGORIES),
        called: None,
    },
];

/// Every check Data Security runs on a store (`DataSecurityCheckCatalog.ts`).
const CHECKS: &[&str] = &[
    "public-read",
    "public-write",
    "public-access-not-blocked",
    "internet-reachable",
    "open-to-all-addresses",
    "snapshot-public",
    "snapshot-shared-externally",
    "shared-with-external-accounts",
    "readable-without-credentials",
    "not-encrypted-at-rest",
    "no-customer-managed-key",
    "encryption-in-transit-not-enforced",
    "weak-tls",
    "no-backups",
    "no-point-in-time-recovery",
    "deletion-protection-off",
    "deleted-data-not-recoverable",
    "access-not-logged",
    "shared-key-access",
    "object-acls-enabled",
    "many-readers",
    "unused-access",
    "secrets-stored",
    "card-security-codes-stored",
    "card-numbers-readable",
    "plaintext-passwords",
    "production-data-in-non-production",
    "stale-sensitive-data",
    "new-personal-data-column",
    "no-owner",
    "sensitive-data-in-telemetry",
    "secrets-in-telemetry",
    "residency-violation",
    "sensitive-data-to-ai",
    "sensitive-data-in-ai-store",
];

const CHECK_GROUPS: &[&str] = &[
    "Exposure",
    "Encryption",
    "Recovery",
    "Visibility",
    "Access",
    "Data hygiene",
    "Telemetry",
    "Residency",
    "AI",
];

/// Every kind of store (`DataStoreKind.ts`).
const STORE_KINDS: &[&str] = &[
    "AWS S3 Bucket",
    "AWS RDS Instance",
    "AWS Aurora Cluster",
    "AWS RDS Snapshot",
    "AWS DynamoDB Table",
    "AWS Redshift Cluster",
    "AWS DocumentDB Cluster",
    "AWS OpenSearch Domain",
    "AWS ElastiCache Cluster",
    "AWS EFS File System",
    "Azure Storage Account",
    "Azure SQL Database",
    "Azure Cosmos DB Account",
    "Azure PostgreSQL Server",
    "Azure MySQL Server",
    "Google Cloud Storage Bucket",
    "Google Cloud SQL Instance",
    "Google BigQuery Dataset",
    "Google Firestore Database",
    "Google Spanner Instance",
    "Google Bigtable Instance",
    "PostgreSQL",
    "MySQL",
    "MongoDB",
    "SQL Server",
    "Oracle",
    "Redis",
    "Elasticsearch",
    "OpenSearch",
    "Snowflake",
    "ClickHouse",
    "Databricks",
    "Amazon Athena",
    "Microsoft Dataverse",
    "Logs",
    "Traces",
    "Exceptions",
    "Session Replays",
    "AI Conversations",
    "Metrics",
    "Security Events",
    "Network Flows",
    "Security Address Vault",
    "Security User Vault",
];

const CATEGORIES: &[&str] = &[
    "Secrets and credentials",
    "Financial",
    "Health",
    "Government ID",
    "Special category",
    "Contact and identity",
    "Business confidential",
];

/// Whether an update writes what such a rule does or matches (`doesUpdateChangeDataSecurityRule`).
pub(super) fn is_written(written: &PgRow) -> bool {
    let works = WORKS.iter().map(|work| work.column);
    let lists = NAME_LISTS.iter().map(|list| list.column);
    works
        .chain(lists)
        .any(|column| written.contains_key(column))
}

/// Refuses these columns on another signal's rule: they would say what it does not do.
pub(super) fn check_says_nothing(written: &PgRow) -> Result<(), DbError> {
    let said = |work: &&Work| given(written, work.column).is_some();
    WORKS.iter().find(said).map_or(Ok(()), |work| {
        Err(refused(format!(
            "{} can only be used by Data Security AI rules.",
            work.title
        )))
    })
}

/// What a new rule does: what a create leaves out is written in, so the rule says all four.
pub(super) fn prepare_new(data: &mut PgRow) -> Result<(), DbError> {
    check(data)?;
    for work in &WORKS {
        if given(data, work.column).is_none() {
            data.insert(work.column.to_string(), json!(work.unless_said));
        }
    }
    Ok(())
}

/// Refuses a rule that says what it cannot: an answer a kind of work does not offer, every one of
/// them off, or a condition on a name nobody has.
pub(super) fn check(values: &PgRow) -> Result<(), DbError> {
    let mut does_something = false;
    for work in &WORKS {
        let says = given(values, work.column);
        let answer = says.map_or(Some(work.unless_said), Value::as_str);
        let Some(answer) = answer.filter(|answer| work.answers.contains(answer)) else {
            return Err(refused(format!(
                "{} must be one of {}.",
                work.title,
                work.answers.join(", ")
            )));
        };
        does_something |= answer != OFF;
    }
    // One that does nothing would still narrow what OneUptime AI works on.
    if !does_something {
        return Err(refused(
            "A Data Security AI rule must turn on at least one kind of work: analyze, contain, fix or judge.",
        ));
    }
    NAME_LISTS
        .iter()
        .try_for_each(|list| check_names(list, values))
}

/// `getDataSecurityAiRuleConditionListProblem`.
fn check_names(list: &NameList, values: &PgRow) -> Result<(), DbError> {
    let Some(value) = given(values, list.column) else {
        return Ok(());
    };
    let title = conditions::title(list.column);
    let Some(written) = value.as_array() else {
        return Err(refused(format!("{title} must be a list.")));
    };
    if written.len() > MOST_VALUES {
        return Err(refused(format!(
            "{title} can hold at most {MOST_VALUES} values."
        )));
    }
    for name in written {
        let Some(name) = name.as_str().filter(|name| !js::trim(name).is_empty()) else {
            return Err(refused(format!("{title} must be a list of names.")));
        };
        match list.names {
            None if js::length(name) > LONGEST_VALUE => {
                return Err(refused(format!(
                    "Each of {title} can be at most {LONGEST_VALUE} characters."
                )));
            }
            Some(names) if !names.contains(&name) => {
                let names = list
                    .called
                    .map_or_else(|| join_with_or(names), String::from);
                let shown = js::slice(name, LONGEST_VALUE);
                return Err(refused(format!(
                    "{title} can only hold {names}; \"{shown}\" is not one of them."
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names a condition takes are the ones Data Security uses: its own rules are held to
    /// Node's answers in `ou-domain-platform`, in the file read here.
    #[test]
    fn the_names_are_the_ones_data_security_uses() -> Result<(), serde_json::Error> {
        let node =
            include_str!("../../../../ou-domain-platform/tests/data_security/node_rules.json");
        let node: Value = serde_json::from_str(node)?;
        let first_of = |rows: &Value, at: usize| -> Vec<String> {
            let rows = rows.as_array().into_iter().flatten();
            let names = rows.filter_map(|row| row.get(at)?.as_str());
            names.map(ToString::to_string).collect()
        };
        assert_eq!(first_of(&node["checks"], 0), CHECKS);
        let mut groups = first_of(&node["checks"], 1);
        groups.sort_unstable();
        groups.dedup();
        let mut known = CHECK_GROUPS.to_vec();
        known.sort_unstable();
        assert_eq!(groups, known);
        assert_eq!(first_of(&node["exposureChecks"], 0), STORE_KINDS);
        Ok(())
    }
}
