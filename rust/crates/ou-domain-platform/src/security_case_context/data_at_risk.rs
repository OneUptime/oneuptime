//! Data stores and identities a security case puts at risk (`SecurityCaseDataAtRisk.ts`).

use super::{bool_of, col_str, id_of, int_of_val, object, select, table};
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_DATA_STORE, ENTITY_OTHER, ENTITY_USER,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Maximum stores returned in `dataAtRisk` (`SECURITY_CASE_IMPACT_MAX_DATA_STORES`).
pub const SECURITY_CASE_IMPACT_MAX_DATA_STORES: usize = 10;
/// Maximum identities returned in `dataAtRisk` (`SECURITY_CASE_IMPACT_MAX_IDENTITIES`).
pub const SECURITY_CASE_IMPACT_MAX_IDENTITIES: usize = 10;
/// Maximum access grants read (`DATA_AT_RISK_MAX_GRANTS`).
pub const DATA_AT_RISK_MAX_GRANTS: u32 = 1000;
/// Maximum data type IDs listed per store (`DATA_AT_RISK_MAX_DATA_TYPES`).
pub const DATA_AT_RISK_MAX_DATA_TYPES: usize = 5;

const DATA_STORE_ENTITY_PREFIX: &str = "data-store:";
const ASSUMED_ROLE: &str = ":assumed-role/";

/// A named identity candidate (`IdentityCandidates.names`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityNameCandidate {
    /// Principal name (role name or email).
    pub name: String,
    /// AWS account ID when derived from an assumed-role ARN.
    pub account: Option<String>,
}

/// Principals and names extracted from a case's entities (`IdentityCandidates`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdentityCandidates {
    /// Principals as clouds write them (up to 200).
    pub principals: Vec<String>,
    /// Names identifying an identity (up to 100).
    pub names: Vec<IdentityNameCandidate>,
}

/// One data store at risk (`SecurityCaseDataStoreAtRiskJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseDataStoreAtRiskJson {
    /// Store UUID.
    pub id: String,
    /// Store name.
    pub name: String,
    /// Store kind.
    pub kind: String,
    /// Effective sensitivity (`sensitivityOverride` or `sensitivity`).
    pub sensitivity: String,
    /// Data types found in the store (up to 5).
    pub data_type_ids: Vec<String>,
    /// Estimated record count, if known.
    pub estimated_records: Option<i64>,
    /// Exposure level.
    pub exposure: String,
    /// Whether the case itself named this store.
    pub is_named_by_case: bool,
    /// Names of the case's identities that can reach this store.
    pub reached_through: Vec<String>,
    /// Distinct identities that can reach this store.
    pub identity_count: usize,
    /// Distinct external identities that can reach this store.
    pub external_identity_count: usize,
}

/// One identity at risk (`SecurityCaseIdentityAtRiskJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseIdentityAtRiskJson {
    /// Identity UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Principal string.
    pub principal: String,
    /// Principal type.
    pub principal_type: String,
    /// Total reachable stores.
    pub store_count: i64,
    /// Reachable sensitive stores.
    pub sensitive_store_count: i64,
    /// Highest sensitivity reachable.
    pub highest_sensitivity: String,
    /// Risk score.
    pub risk_score: i64,
}

/// Data at risk payload on `SecurityCaseImpactJson` (`SecurityCaseDataAtRiskJson`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseDataAtRiskJson {
    /// Most sensitive stores first (up to 10).
    pub stores: Vec<SecurityCaseDataStoreAtRiskJson>,
    /// Case's matched identities, highest risk score first (up to 10).
    pub identities: Vec<SecurityCaseIdentityAtRiskJson>,
    /// Whether more than 10 stores are at risk.
    pub has_more_stores: bool,
}

/// Extracts the store key from a `"data-store:<key>"` entity value (`getDataStoreKeyOfEntityValue`).
pub fn get_data_store_key_of_entity_value(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.len() <= DATA_STORE_ENTITY_PREFIX.len() {
        return None;
    }
    let (prefix, rest) = trimmed.split_at(DATA_STORE_ENTITY_PREFIX.len());
    if !prefix.eq_ignore_ascii_case(DATA_STORE_ENTITY_PREFIX) {
        return None;
    }
    let key = rest.trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// Builds identity lookup candidates from a case's entities (`getIdentityCandidates`).
pub fn get_identity_candidates(entities: &[SecurityEntity]) -> IdentityCandidates {
    let mut principals: Vec<String> = Vec::new();
    let mut principal_set: HashSet<String> = HashSet::new();
    let mut names: Vec<IdentityNameCandidate> = Vec::new();
    let mut name_keys: HashSet<String> = HashSet::new();

    let mut add_principal = |p: String| {
        if principals.len() < 200 && principal_set.insert(p.clone()) {
            principals.push(p);
        }
    };
    let mut add_name = |key: String, candidate: IdentityNameCandidate| {
        if names.len() < 100 && name_keys.insert(key) {
            names.push(candidate);
        }
    };

    for entity in entities {
        if entity.entity_type != ENTITY_USER && entity.entity_type != ENTITY_OTHER {
            continue;
        }
        let trimmed = entity.value.trim();
        let units: Vec<u16> = trimmed.encode_utf16().collect();
        let value = if units.len() > 500 {
            String::from_utf16_lossy(&units[..500])
        } else {
            trimmed.to_string()
        };
        if value.is_empty() {
            continue;
        }
        add_principal(value.clone());

        if value.starts_with("arn:") && value.contains(ASSUMED_ROLE) {
            let parts: Vec<&str> = value.split(':').collect();
            let partition = parts
                .get(1)
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or("aws");
            let account = parts.get(4).copied().unwrap_or("");
            let rest = if parts.len() > 5 {
                parts[5..].join(":")
            } else {
                String::new()
            };
            let role = rest.split('/').nth(1).unwrap_or("").trim();
            if !account.is_empty() && !role.is_empty() {
                add_principal(format!("arn:{partition}:iam::{account}:role/{role}"));
                add_name(
                    format!("{account}|{role}"),
                    IdentityNameCandidate {
                        name: role.to_string(),
                        account: Some(account.to_string()),
                    },
                );
            }
            continue;
        }

        if value.contains('@') && !value.contains(':') && !value.contains(' ') {
            add_principal(format!("user:{value}"));
            add_principal(format!("serviceAccount:{value}"));
            add_name(
                value.to_lowercase(),
                IdentityNameCandidate {
                    name: value,
                    account: None,
                },
            );
        }
    }

    IdentityCandidates { principals, names }
}

fn is_named_identity(row: &PgRow, candidates: &[IdentityNameCandidate]) -> bool {
    let name = col_str(row, "principalName").trim().to_string();
    let principal = col_str(row, "principal");
    candidates.iter().any(|c| {
        if let Some(account) = &c.account {
            name == c.name && principal.contains(&format!(":{account}:"))
        } else {
            name.eq_ignore_ascii_case(&c.name)
        }
    })
}

fn sensitivity_rank(s: &str) -> i32 {
    match s {
        "Restricted" => 3,
        "Confidential" => 2,
        "Internal" => 1,
        _ => 0,
    }
}

fn is_data_sensitivity(s: &str) -> bool {
    matches!(s, "Restricted" | "Confidential" | "Internal" | "Public")
}

fn sensitivity_of(row: &PgRow) -> String {
    let override_val = col_str(row, "sensitivityOverride");
    if is_data_sensitivity(&override_val) {
        return override_val;
    }
    let base = col_str(row, "sensitivity");
    if is_data_sensitivity(&base) {
        return base;
    }
    "Public".to_string()
}

/// Sorts stores at risk: most sensitive first, then most records, then name (`sortStoresAtRisk`).
pub fn sort_stores_at_risk(stores: &mut [SecurityCaseDataStoreAtRiskJson]) {
    stores.sort_by(|a, b| {
        sensitivity_rank(&b.sensitivity)
            .cmp(&sensitivity_rank(&a.sensitivity))
            .then_with(|| {
                b.estimated_records
                    .unwrap_or(0)
                    .cmp(&a.estimated_records.unwrap_or(0))
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Reads the data stores and identities a security case puts at risk (`SecurityCaseDataAtRisk.read`).
///
/// # Errors
///
/// Propagates `DbError` (preserving RBAC refusal so `Impact` reports `unreadableSources: ["DataStores"]`).
pub async fn read_data_at_risk(
    service: &PgService,
    project_id: Uuid,
    entities: &[SecurityEntity],
    props: &InteractionProps,
) -> Result<SecurityCaseDataAtRiskJson, DbError> {
    let mut store_keys: Vec<String> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    for entity in entities {
        if entity.entity_type != ENTITY_DATA_STORE {
            continue;
        }
        if let Some(key) = get_data_store_key_of_entity_value(&entity.value) {
            if seen_keys.insert(key.clone())
                && store_keys.len() < SECURITY_CASE_IMPACT_MAX_DATA_STORES
            {
                store_keys.push(key);
            }
        }
    }

    let candidates = get_identity_candidates(entities);
    if store_keys.is_empty() && candidates.principals.is_empty() {
        return Ok(SecurityCaseDataAtRiskJson::default());
    }

    let identities = read_identities(service, project_id, &candidates, props).await?;

    let store_tbl = table("DataStore")?;
    let store_sel = select(&[
        "_id",
        "name",
        "kind",
        "sensitivity",
        "sensitivityOverride",
        "dataTypeIds",
        "estimatedRecords",
        "exposure",
        "storeKey",
    ]);

    let named = if !store_keys.is_empty() {
        service
            .find_by(
                store_tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        "storeKey",
                        json!({ "_type": "Includes", "value": store_keys }),
                    ),
                    ("isArchived", json!(false)),
                ]),
                Some(&store_sel),
                None,
                0,
                u32::try_from(SECURITY_CASE_IMPACT_MAX_DATA_STORES).unwrap_or(10),
                props,
                false,
            )
            .await?
            .rows
    } else {
        Vec::new()
    };

    let mut reached_through: HashMap<String, HashSet<String>> = HashMap::new();
    let mut name_of: HashMap<String, String> = HashMap::new();
    let mut identity_principals: Vec<String> = Vec::new();
    for identity in &identities {
        let principal = col_str(identity, "principal");
        let p_name = col_str(identity, "principalName");
        let display = if !p_name.is_empty() {
            p_name
        } else {
            principal.clone()
        };
        name_of.insert(principal.clone(), display);
        identity_principals.push(principal);
    }

    let access_tbl = table("DataStoreAccess")?;
    if !identities.is_empty() {
        let grants = service
            .find_by(
                access_tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        "principal",
                        json!({ "_type": "Includes", "value": identity_principals }),
                    ),
                ]),
                Some(&select(&["dataStoreId", "principal"])),
                None,
                0,
                DATA_AT_RISK_MAX_GRANTS,
                props,
                false,
            )
            .await?
            .rows;
        for grant in grants {
            let Some(store_id) = id_of(&grant, "dataStoreId") else {
                continue;
            };
            let principal = col_str(&grant, "principal");
            let label = name_of.get(&principal).cloned().unwrap_or(principal);
            reached_through.entry(store_id).or_default().insert(label);
        }
    }

    let named_ids: HashSet<String> = named.iter().filter_map(|s| id_of(s, "_id")).collect();
    let reached_ids: Vec<String> = reached_through
        .keys()
        .filter(|id| !named_ids.contains(*id))
        .take(usize::try_from(DATA_AT_RISK_MAX_GRANTS).unwrap_or(1000))
        .cloned()
        .collect();

    let reached = if !reached_ids.is_empty() {
        service
            .find_by(
                store_tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    ("_id", json!({ "_type": "Includes", "value": reached_ids })),
                    ("isArchived", json!(false)),
                ]),
                Some(&store_sel),
                None,
                0,
                DATA_AT_RISK_MAX_GRANTS,
                props,
                false,
            )
            .await?
            .rows
    } else {
        Vec::new()
    };

    let mut at_risk: Vec<SecurityCaseDataStoreAtRiskJson> = named
        .into_iter()
        .chain(reached.into_iter())
        .filter_map(|store| {
            let id = id_of(&store, "_id")?;
            let data_type_ids = store
                .get("dataTypeIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .take(DATA_AT_RISK_MAX_DATA_TYPES)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let mut through: Vec<String> = reached_through
                .get(&id)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            through.sort();

            Some(SecurityCaseDataStoreAtRiskJson {
                is_named_by_case: named_ids.contains(&id),
                id,
                name: col_str(&store, "name"),
                kind: col_str(&store, "kind"),
                sensitivity: sensitivity_of(&store),
                data_type_ids,
                estimated_records: int_of_val(store.get("estimatedRecords")),
                exposure: col_str(&store, "exposure"),
                reached_through: through,
                identity_count: 0,
                external_identity_count: 0,
            })
        })
        .collect();

    sort_stores_at_risk(&mut at_risk);
    let has_more_stores = at_risk.len() > SECURITY_CASE_IMPACT_MAX_DATA_STORES;
    at_risk.truncate(SECURITY_CASE_IMPACT_MAX_DATA_STORES);

    if !at_risk.is_empty() {
        let listed_ids: Vec<String> = at_risk.iter().map(|s| s.id.clone()).collect();
        let all_grants = service
            .find_by(
                access_tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        "dataStoreId",
                        json!({ "_type": "Includes", "value": listed_ids }),
                    ),
                ]),
                Some(&select(&["dataStoreId", "principal", "isExternal"])),
                None,
                0,
                DATA_AT_RISK_MAX_GRANTS * 5,
                props,
                false,
            )
            .await?
            .rows;
        let mut who: HashMap<String, HashMap<String, bool>> = HashMap::new();
        for grant in all_grants {
            let Some(store_id) = id_of(&grant, "dataStoreId") else {
                continue;
            };
            let principal = col_str(&grant, "principal");
            let is_ext = bool_of(&grant, "isExternal").unwrap_or(false);
            let entry = who
                .entry(store_id)
                .or_default()
                .entry(principal)
                .or_insert(false);
            *entry = *entry || is_ext;
        }
        for store in &mut at_risk {
            if let Some(principals) = who.get(&store.id) {
                store.identity_count = principals.len();
                store.external_identity_count = principals.values().filter(|&&ext| ext).count();
            }
        }
    }

    let mut identity_items: Vec<SecurityCaseIdentityAtRiskJson> = identities
        .into_iter()
        .filter_map(|row| {
            let id = id_of(&row, "_id")?;
            let principal = col_str(&row, "principal");
            let p_name = col_str(&row, "principalName");
            let highest = col_str(&row, "highestSensitivity");
            Some(SecurityCaseIdentityAtRiskJson {
                id,
                name: if !p_name.is_empty() {
                    p_name
                } else {
                    principal.clone()
                },
                principal,
                principal_type: col_str(&row, "principalType"),
                store_count: int_of_val(row.get("storeCount")).unwrap_or(0),
                sensitive_store_count: int_of_val(row.get("sensitiveStoreCount")).unwrap_or(0),
                highest_sensitivity: if !highest.is_empty() {
                    highest
                } else {
                    "Public".to_string()
                },
                risk_score: int_of_val(row.get("riskScore")).unwrap_or(0),
            })
        })
        .collect();
    identity_items.sort_by(|a, b| {
        b.risk_score
            .cmp(&a.risk_score)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(SecurityCaseDataAtRiskJson {
        stores: at_risk,
        identities: identity_items,
        has_more_stores,
    })
}

async fn read_identities(
    service: &PgService,
    project_id: Uuid,
    candidates: &IdentityCandidates,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    if candidates.principals.is_empty() {
        return Ok(Vec::new());
    }
    let tbl = table("DataSecurityIdentity")?;
    let sel = select(&[
        "_id",
        "principal",
        "principalName",
        "principalType",
        "storeCount",
        "sensitiveStoreCount",
        "highestSensitivity",
        "riskScore",
    ]);
    let max_id = u32::try_from(SECURITY_CASE_IMPACT_MAX_IDENTITIES).unwrap_or(10);

    let by_principal = service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                (
                    "principal",
                    json!({ "_type": "Includes", "value": candidates.principals }),
                ),
            ]),
            Some(&sel),
            None,
            0,
            max_id,
            props,
            false,
        )
        .await?
        .rows;

    let by_name = if !candidates.names.is_empty() {
        let name_vals: Vec<String> = candidates.names.iter().map(|c| c.name.clone()).collect();
        service
            .find_by(
                tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        "principalName",
                        json!({ "_type": "Includes", "value": name_vals }),
                    ),
                ]),
                Some(&sel),
                None,
                0,
                max_id * 5,
                props,
                false,
            )
            .await?
            .rows
            .into_iter()
            .filter(|row| is_named_identity(row, &candidates.names))
            .collect()
    } else {
        Vec::new()
    };

    let mut unique = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in by_principal.into_iter().chain(by_name.into_iter()) {
        if unique.len() >= SECURITY_CASE_IMPACT_MAX_IDENTITIES {
            break;
        }
        if let Some(id) = id_of(&row, "_id") {
            if seen.insert(id) {
                unique.push(row);
            }
        }
    }
    Ok(unique)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_candidates_expand_assumed_role_and_email() {
        let entities = vec![
            SecurityEntity::new(
                ENTITY_USER,
                "arn:aws:sts::123456789012:assumed-role/payments-role/session-1",
            ),
            SecurityEntity::new(ENTITY_USER, "alice@acme.example"),
            SecurityEntity::new(ENTITY_DATA_STORE, "data-store:s3:prod-pii"),
        ];
        let c = get_identity_candidates(&entities);
        assert!(c
            .principals
            .contains(&"arn:aws:iam::123456789012:role/payments-role".to_string()));
        assert!(c
            .principals
            .contains(&"user:alice@acme.example".to_string()));
        assert!(c
            .principals
            .contains(&"serviceAccount:alice@acme.example".to_string()));
        assert_eq!(
            get_data_store_key_of_entity_value("DATA-STORE:s3:prod-pii"),
            Some("s3:prod-pii".to_string())
        );
    }
}
