//! AWS WAF, Azure WAF, and Google Cloud Armor destination adapters
//! (`AwsWafBlockDestination.ts`, `AzureWafBlockDestination.ts`, `CloudArmorBlockDestination.ts`).

use super::types::{
    format_en_us_number, provider_name, BlockEntry, DestinationAdapter, DestinationCapacity,
    DestinationError, HeldItem, SupportVerdict, WriteResult,
};
use crate::security_cloud_waf::aws::{
    rule_details_json, AwsWafBlocklistGroup, AwsWafRuleState, AwsWafSetAddition,
};
use crate::security_cloud_waf::azure::{AzureWafPolicyBlocklist, AzureWafState};
use crate::security_cloud_waf::gcp::{CloudArmorPolicyBlocklist, CloudArmorState};
use crate::security_cloud_waf::service::{
    azure_waf_lock_key, cloud_armor_lock_key, does_waf_blocklist_add_rule, load_project_cloud_wafs,
    record_azure_waf_state, record_cloud_armor_state, record_cloud_waf_state, CloudWafRow,
};
use crate::security_cloud_waf::types::{
    aws_waf_address_family, cloud_waf_reason, cloud_waf_reasons, parse_aws_waf_arn,
    parse_azure_waf_policy_id, parse_cloud_armor_policy_id, project_suffix, to_aws_waf_address,
    to_azure_waf_address, to_cloud_armor_range, AwsWafArn, AwsWafBlocklistSetSpec,
    AzureWafPolicyKind, AzureWafPolicyRef, AzureWafRuleDetails, CloudArmorPolicyRef,
    CloudArmorRuleDetails, CloudWafStatus, SecurityBlockReason, AWS_WAF_IP_SET_MAX_ADDRESSES,
};
use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::{Action, IndicatorType};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

// ============================================================================
// Shared CloudConnection loader
// ============================================================================

struct LoadedCloudConn {
    config: Option<Value>,
    settings: ConnectionSettings,
}

async fn load_cloud_connections(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<HashMap<Uuid, LoadedCloudConn>, String> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "provider", "config", "secrets"
           FROM "CloudConnection"
           WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load CloudConnection rows: {e}"))?;

    let mut map = HashMap::new();
    for r in rows {
        let id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let provider: String = r
            .try_get::<Option<String>, _>("provider")
            .ok()
            .flatten()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let config: Option<Value> = r.try_get("config").ok().flatten();
        let secrets_text: String = r
            .try_get::<Option<String>, _>("secrets")
            .ok()
            .flatten()
            .unwrap_or_default();
        match ConnectionSettings::from_row(
            project_id,
            id,
            &provider,
            config.as_ref(),
            &secrets_text,
            encryption_secret,
            previous_encryption_secret,
        ) {
            Ok(settings) => {
                map.insert(id, LoadedCloudConn { config, settings });
            }
            Err(err) => {
                tracing::warn!(
                    %project_id,
                    connection_id = %id,
                    error = %err.message,
                    "CloudWafDestinationSource: could not read cloud connection settings"
                );
            }
        }
    }
    Ok(map)
}

fn find_aws_waf_set(
    specs: &[AwsWafBlocklistSetSpec],
    action: Action,
    family: AddressFamily,
) -> Option<&AwsWafBlocklistSetSpec> {
    specs
        .iter()
        .find(|s| s.action == action && s.family == family)
}

// ============================================================================
// AWS WAF Destination
// ============================================================================

/// Reconciler destination for one AWS WAF web ACL (`AwsWafBlockDestination`).
pub struct AwsWafDestination {
    pool: PgPool,
    key: String,
    lock_key: String,
    name: String,
    connection_id: Option<Uuid>,
    web_acl: AwsWafArn,
    adds_rule: bool,
    row: Mutex<CloudWafRow>,
    group: Arc<Mutex<AwsWafBlocklistGroup>>,
    now: DateTime<Utc>,
}

impl std::fmt::Debug for AwsWafDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsWafDestination")
            .field("key", &self.key)
            .field("name", &self.name)
            .field("adds_rule", &self.adds_rule)
            .finish_non_exhaustive()
    }
}

impl AwsWafDestination {
    async fn record_state(
        &self,
        state: &AwsWafRuleState,
        rule_names: &crate::security_cloud_waf::types::AwsWafRuleNames,
    ) {
        let mut row = self.row.lock().await;
        let details = rule_details_json(state, rule_names, self.adds_rule);
        if let Err(err) = record_cloud_waf_state(
            &self.pool,
            &mut row,
            state.status,
            &state.message,
            None,
            &details,
            self.now,
            false,
        )
        .await
        {
            tracing::warn!(
                destination = %self.name,
                error = %err.message(),
                "AwsWafDestination: could not record web ACL status"
            );
        }
    }
}

#[async_trait]
impl DestinationAdapter for AwsWafDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    fn provider(&self) -> &'static str {
        provider_name::AWS_WAF
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        self.connection_id
    }

    fn can_challenge(&self) -> bool {
        true
    }

    fn has_update(&self) -> bool {
        true
    }

    fn supports(
        &self,
        _indicator_type: IndicatorType,
        _action: Action,
        value: &str,
    ) -> SupportVerdict {
        if to_aws_waf_address(value).is_none() {
            SupportVerdict::Unsupported {
                reason: "AWS WAF holds IPv4 and IPv6 addresses and ranges only".to_string(),
                reason_sentence: None,
            }
        } else {
            SupportVerdict::Supported
        }
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        let specs_len = self.group.lock().await.specs.len();
        Ok(DestinationCapacity {
            limit: Some(AWS_WAF_IP_SET_MAX_ADDRESSES * specs_len),
            full_reason: Some(format!(
                "the AWS WAF IP sets are full ({} addresses each)",
                format_en_us_number(AWS_WAF_IP_SET_MAX_ADDRESSES)
            )),
            full_sentence: None,
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let client_address = self.row.lock().await.client_address;
        let (state, rule_names, specs, sets) = {
            let mut group = self.group.lock().await;
            let state = group
                .read_rule_state(&self.web_acl, client_address, self.adds_rule, None)
                .await
                .map_err(|e| DestinationError::plain(e.message))?;
            let specs = group.specs.clone();
            let rule_names = group.rule_names.clone();
            let mut sets = Vec::with_capacity(specs.len());
            for spec in &specs {
                let set = group
                    .read_set(spec.key)
                    .await
                    .map_err(|e| DestinationError::plain(e.message))?;
                sets.push((spec.clone(), set));
            }
            (state, rule_names, specs, sets)
        };
        let _ = specs;

        if !self.adds_rule || state.status == CloudWafStatus::Enforcing {
            self.record_state(&state, &rule_names).await;
        }

        let mut held = Vec::new();
        for (spec, set) in sets {
            let Some(set) = set else {
                continue;
            };
            let is_enforced = state.enforced_set_keys.iter().any(|k| k == spec.key);
            if !is_enforced && self.adds_rule {
                // Missing rule is put back on update() when the blocks are re-added.
                continue;
            }
            for value in AwsWafBlocklistGroup::values_of(&set) {
                held.push(HeldItem {
                    value,
                    action: spec.action.as_str().to_string(),
                    provider_ref: Some(spec.name.clone()),
                    confirmed_at: None,
                    is_propagating: !is_enforced,
                    expires_at: None,
                    not_in_force_reason: None,
                    not_in_force_sentence: None,
                });
            }
        }
        Ok(held)
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(self.update(entries, &[]).await?.0)
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(self.update(&[], items).await?.1)
    }

    async fn update(
        &self,
        add: &[BlockEntry],
        remove: &[HeldItem],
    ) -> Result<(Vec<WriteResult>, Vec<WriteResult>), DestinationError> {
        let client_address = self.row.lock().await.client_address;

        let (mut applied, removed, rule_state_opt, rule_names) = {
            let mut group = self.group.lock().await;
            let specs = group.specs.clone();
            let rule_names = group.rule_names.clone();

            let mut by_set: HashMap<
                &'static str,
                (Action, String, Vec<AwsWafSetAddition>, Vec<String>),
            > = HashMap::new();
            let mut applied = Vec::new();
            let mut removed = Vec::new();

            for item in remove {
                let action = Action::from_name(&item.action).unwrap_or(Action::Block);
                let spec = aws_waf_address_family(&item.value)
                    .and_then(|fam| find_aws_waf_set(&specs, action, fam));
                let Some(spec) = spec else {
                    removed.push(WriteResult {
                        value: item.value.clone(),
                        action: item.action.clone(),
                        is_done: true,
                        provider_ref: None,
                        error: None,
                        error_sentence: None,
                    });
                    continue;
                };
                by_set
                    .entry(spec.key)
                    .or_insert_with(|| (spec.action, spec.name.clone(), Vec::new(), Vec::new()))
                    .3
                    .push(item.value.clone());
            }

            for entry in add {
                let spec = aws_waf_address_family(&entry.value)
                    .and_then(|fam| find_aws_waf_set(&specs, entry.action, fam));
                let cidr = to_aws_waf_address(&entry.value);
                let (Some(spec), Some(cidr)) = (spec, cidr) else {
                    applied.push(WriteResult {
                        value: entry.value.clone(),
                        action: entry.action.as_str().to_string(),
                        is_done: false,
                        provider_ref: None,
                        error: Some(
                            "AWS WAF holds IPv4 and IPv6 addresses and ranges only".to_string(),
                        ),
                        error_sentence: None,
                    });
                    continue;
                };
                by_set
                    .entry(spec.key)
                    .or_insert_with(|| (spec.action, spec.name.clone(), Vec::new(), Vec::new()))
                    .2
                    .push(AwsWafSetAddition {
                        value: entry.value.clone(),
                        cidr,
                    });
            }

            // Deterministic set order across runs
            let mut keys: Vec<&'static str> = by_set.keys().copied().collect();
            keys.sort_unstable();
            for key in keys {
                if let Some((action, spec_name, adds, rems)) = by_set.remove(key) {
                    let (added_res, removed_res) = group
                        .change_set(key, &adds, &rems)
                        .await
                        .map_err(|e| DestinationError::plain(e.message))?;
                    for r in added_res {
                        applied.push(WriteResult {
                            value: r.value,
                            action: action.as_str().to_string(),
                            is_done: r.is_done,
                            provider_ref: r.is_done.then(|| spec_name.clone()),
                            error: r.error,
                            error_sentence: None,
                        });
                    }
                    for r in removed_res {
                        removed.push(WriteResult {
                            value: r.value,
                            action: action.as_str().to_string(),
                            is_done: r.is_done,
                            provider_ref: r.is_done.then(|| spec_name.clone()),
                            error: r.error,
                            error_sentence: None,
                        });
                    }
                }
            }

            let is_any_added = applied.iter().any(|r| r.is_done);
            if !self.adds_rule && is_any_added {
                if let Err(err) = group.ensure_sets().await {
                    tracing::warn!(
                        destination = %self.name,
                        error = %err.message,
                        "AwsWafDestination: could not make every IP set"
                    );
                }
            }

            let rule_state_opt = if self.adds_rule && is_any_added {
                let state = match group.ensure_rules(&self.web_acl, client_address).await {
                    Ok(s) => s,
                    Err(err) => AwsWafRuleState {
                        status: CloudWafStatus::Failed,
                        message: format!(
                            "OneUptime could not add its rules to {}: {}",
                            self.web_acl.name, err.message
                        ),
                        enforced_set_keys: Vec::new(),
                        block_priority: None,
                        challenge_priority: None,
                        set_arns: HashMap::new(),
                        sampled_metric_names: HashMap::new(),
                    },
                };
                Some(state)
            } else {
                None
            };

            (applied, removed, rule_state_opt, rule_names)
        };

        if let Some(state) = rule_state_opt {
            self.record_state(&state, &rule_names).await;
            if state.status != CloudWafStatus::Enforcing {
                for r in &mut applied {
                    if r.is_done {
                        r.is_done = false;
                        r.provider_ref = None;
                        r.error = Some(state.message.clone());
                    }
                }
            }
        }

        Ok((applied, removed))
    }
}

/// Lists AWS WAF web ACL destinations for `project_id`, sharing one `AwsWafBlocklistGroup` per
/// `(connectionId, accountId, region, scope)`.
pub async fn find_aws_waf_destinations(
    pool: &PgPool,
    clouds: &Arc<Clouds>,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows: Vec<CloudWafRow> = load_project_cloud_wafs(pool, project_id)
        .await
        .map_err(|e| e.message().to_string())?
        .into_iter()
        .filter(|r| r.cloud_provider == "aws")
        .collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let conn_ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|r| r.cloud_connection_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let conns = load_cloud_connections(
        pool,
        project_id,
        &conn_ids,
        encryption_secret,
        previous_encryption_secret,
    )
    .await?;

    let mut groups: HashMap<String, Arc<Mutex<AwsWafBlocklistGroup>>> = HashMap::new();
    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::new();

    for row in rows {
        let Some(conn_id) = row.cloud_connection_id else {
            continue;
        };
        let Some(conn) = conns.get(&conn_id) else {
            continue;
        };
        let Some(web_acl) = parse_aws_waf_arn(&row.waf_id) else {
            continue;
        };
        let lock_key = AwsWafBlocklistGroup::lock_key(
            &project_id.to_string(),
            &web_acl.account_id,
            &web_acl.region,
            web_acl.scope,
        );
        let group_key = format!("{conn_id}|{lock_key}");
        let group = groups
            .entry(group_key)
            .or_insert_with(|| {
                Arc::new(Mutex::new(AwsWafBlocklistGroup::new(
                    Arc::clone(clouds),
                    conn.settings.clone(),
                    &project_id.to_string(),
                    web_acl.account_id.clone(),
                    web_acl.region.clone(),
                    web_acl.scope,
                )))
            })
            .clone();

        let label = if row.name.is_empty() {
            web_acl.name.clone()
        } else {
            row.name.clone()
        };
        out.push(Box::new(AwsWafDestination {
            pool: pool.clone(),
            key: format!("AwsWaf:{}", row.id),
            lock_key,
            name: format!("AWS WAF ({label})"),
            connection_id: Some(conn_id),
            web_acl,
            adds_rule: does_waf_blocklist_add_rule(conn.config.as_ref()),
            row: Mutex::new(row),
            group,
            now,
        }));
    }

    Ok(out)
}

// ============================================================================
// Azure WAF Destination
// ============================================================================

/// Reconciler destination for one Azure WAF policy (`AzureWafBlockDestination`).
pub struct AzureWafDestination {
    pool: PgPool,
    key: String,
    lock_key: String,
    name: String,
    connection_id: Option<Uuid>,
    policy: AzureWafPolicyRef,
    row: Mutex<CloudWafRow>,
    keeper: Mutex<AzureWafPolicyBlocklist>,
    cached_state: Mutex<Option<AzureWafState>>,
    now: DateTime<Utc>,
}

impl std::fmt::Debug for AzureWafDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureWafDestination")
            .field("key", &self.key)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl AzureWafDestination {
    fn why_not(&self, action: Action, value: &str) -> Option<SecurityBlockReason> {
        if action == Action::Challenge {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::CANNOT_CHALLENGE,
                [("product", "Azure WAF")],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        if to_azure_waf_address(AzureWafPolicyKind::FrontDoor, value).is_none() {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::NOT_AN_ADDRESS,
                [("product", "Azure WAF")],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        if to_azure_waf_address(self.policy.kind, value).is_none() {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::IPV4_ONLY,
                [("value", value)],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        None
    }

    async fn read_state(&self, force: bool) -> Result<AzureWafState, DestinationError> {
        let mut cached = self.cached_state.lock().await;
        if !force {
            if let Some(state) = cached.as_ref() {
                return Ok(state.clone());
            }
        }
        let state = self
            .keeper
            .lock()
            .await
            .read_state(force)
            .await
            .map_err(|e| DestinationError::with_reason(e.reason))?;
        *cached = Some(state.clone());
        Ok(state)
    }
}

#[async_trait]
impl DestinationAdapter for AzureWafDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    fn provider(&self) -> &'static str {
        provider_name::AZURE_WAF
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        self.connection_id
    }

    fn can_challenge(&self) -> bool {
        false
    }

    fn has_update(&self) -> bool {
        true
    }

    async fn prepare(&self) -> Result<(), DestinationError> {
        self.keeper
            .lock()
            .await
            .rewrite_if_needed()
            .await
            .map_err(|e| DestinationError::with_reason(e.reason))?;
        Ok(())
    }

    fn supports(
        &self,
        _indicator_type: IndicatorType,
        action: Action,
        value: &str,
    ) -> SupportVerdict {
        match self.why_not(action, value) {
            Some(reason) => SupportVerdict::Unsupported {
                reason: reason.fill_english(),
                reason_sentence: Some(reason),
            },
            None => SupportVerdict::Supported,
        }
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        let state = self.read_state(false).await?;
        Ok(DestinationCapacity {
            limit: Some(state.capacity),
            full_reason: Some(state.full_reason.fill_english()),
            full_sentence: Some(state.full_reason),
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let has_cached = self.cached_state.lock().await.is_some();
        let state = self.read_state(!has_cached).await?;
        *self.cached_state.lock().await = None;

        {
            let mut row = self.row.lock().await;
            if let Err(err) =
                record_azure_waf_state(&self.pool, &mut row, &state, self.now, false).await
            {
                tracing::warn!(
                    destination = %self.name,
                    error = %err.message(),
                    "AzureWafDestination: could not record policy status"
                );
            }
        }

        Ok(state
            .held
            .into_iter()
            .map(|item| {
                let not_in_force_reason = item.not_in_force.as_ref().map(|r| r.fill_english());
                HeldItem {
                    value: item.value,
                    action: Action::Block.as_str().to_string(),
                    provider_ref: Some(item.rule),
                    confirmed_at: None,
                    is_propagating: item.is_propagating,
                    expires_at: None,
                    not_in_force_reason,
                    not_in_force_sentence: item.not_in_force,
                }
            })
            .collect())
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(self.update(entries, &[]).await?.0)
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(self.update(&[], items).await?.1)
    }

    async fn update(
        &self,
        add: &[BlockEntry],
        remove: &[HeldItem],
    ) -> Result<(Vec<WriteResult>, Vec<WriteResult>), DestinationError> {
        let mut refused = Vec::new();
        let mut add_values = Vec::new();

        for entry in add {
            if let Some(reason) = self.why_not(entry.action, &entry.value) {
                refused.push(WriteResult {
                    value: entry.value.clone(),
                    action: entry.action.as_str().to_string(),
                    is_done: false,
                    provider_ref: None,
                    error: Some(reason.fill_english()),
                    error_sentence: Some(reason),
                });
            } else {
                add_values.push(entry.value.clone());
            }
        }

        let remove_values: Vec<String> = remove.iter().map(|i| i.value.clone()).collect();
        let (written_add, written_remove) = self
            .keeper
            .lock()
            .await
            .change(&add_values, &remove_values)
            .await;
        *self.cached_state.lock().await = None;

        let map_result = |r: crate::security_cloud_waf::azure::AzureWafWriteResult| WriteResult {
            value: r.value,
            action: Action::Block.as_str().to_string(),
            is_done: r.is_done,
            provider_ref: r.rule,
            error: r.reason.as_ref().map(|x| x.fill_english()),
            error_sentence: r.reason,
        };

        let mut applied: Vec<WriteResult> = written_add.into_iter().map(map_result).collect();
        applied.extend(refused);
        let removed: Vec<WriteResult> = written_remove.into_iter().map(map_result).collect();
        Ok((applied, removed))
    }
}

/// Lists Azure WAF policy destinations for `project_id`.
pub async fn find_azure_waf_destinations(
    pool: &PgPool,
    clouds: &Arc<Clouds>,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows: Vec<CloudWafRow> = load_project_cloud_wafs(pool, project_id)
        .await
        .map_err(|e| e.message().to_string())?
        .into_iter()
        .filter(|r| r.cloud_provider == "azure")
        .collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let conn_ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|r| r.cloud_connection_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let conns = load_cloud_connections(
        pool,
        project_id,
        &conn_ids,
        encryption_secret,
        previous_encryption_secret,
    )
    .await?;

    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::new();
    for row in rows {
        let Some(conn_id) = row.cloud_connection_id else {
            continue;
        };
        let Some(conn) = conns.get(&conn_id) else {
            continue;
        };
        let Some(policy) = parse_azure_waf_policy_id(&row.waf_id) else {
            continue;
        };
        let display = if row.name.is_empty() {
            policy.name.clone()
        } else {
            row.name.clone()
        };
        let details = row
            .rule_details
            .as_ref()
            .and_then(AzureWafRuleDetails::from_json);
        let keeper = AzureWafPolicyBlocklist::new(
            Arc::clone(clouds),
            conn.settings.clone(),
            policy.clone(),
            display.clone(),
            project_suffix(&project_id.to_string()),
            row.client_address,
            details,
        );
        let lock_key = azure_waf_lock_key(project_id, &policy);
        out.push(Box::new(AzureWafDestination {
            pool: pool.clone(),
            key: format!("AzureWaf:{}", row.id),
            lock_key,
            name: format!("Azure WAF ({display})"),
            connection_id: Some(conn_id),
            policy,
            row: Mutex::new(row),
            keeper: Mutex::new(keeper),
            cached_state: Mutex::new(None),
            now,
        }));
    }
    Ok(out)
}

// ============================================================================
// Google Cloud Armor Destination
// ============================================================================

/// Reconciler destination for one Google Cloud Armor security policy
/// (`CloudArmorBlockDestination`).
pub struct CloudArmorDestination {
    pool: PgPool,
    key: String,
    lock_key: String,
    name: String,
    connection_id: Option<Uuid>,
    row: Mutex<CloudWafRow>,
    keeper: Mutex<CloudArmorPolicyBlocklist>,
    cached_state: Mutex<Option<CloudArmorState>>,
    now: DateTime<Utc>,
}

impl std::fmt::Debug for CloudArmorDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudArmorDestination")
            .field("key", &self.key)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CloudArmorDestination {
    fn why_not(action: Action, value: &str) -> Option<SecurityBlockReason> {
        if action == Action::Challenge {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::CANNOT_CHALLENGE,
                [("product", "Cloud Armor")],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        if to_cloud_armor_range(value).is_none() {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::NOT_AN_ADDRESS,
                [("product", "Cloud Armor")],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        None
    }

    async fn read_state(&self, force: bool) -> Result<CloudArmorState, DestinationError> {
        let mut cached = self.cached_state.lock().await;
        if !force {
            if let Some(state) = cached.as_ref() {
                return Ok(state.clone());
            }
        }
        let state = self
            .keeper
            .lock()
            .await
            .read_state(force)
            .await
            .map_err(|e| DestinationError::with_reason(e.reason))?;
        *cached = Some(state.clone());
        Ok(state)
    }
}

#[async_trait]
impl DestinationAdapter for CloudArmorDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    fn provider(&self) -> &'static str {
        provider_name::CLOUD_ARMOR
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        self.connection_id
    }

    fn can_challenge(&self) -> bool {
        false
    }

    fn has_update(&self) -> bool {
        true
    }

    async fn prepare(&self) -> Result<(), DestinationError> {
        let has_details = self
            .row
            .lock()
            .await
            .rule_details
            .as_ref()
            .and_then(CloudArmorRuleDetails::from_json)
            .is_some();

        if !has_details {
            let state = self
                .keeper
                .lock()
                .await
                .set_up()
                .await
                .map_err(|e| DestinationError::with_reason(e.reason))?;
            {
                let mut row = self.row.lock().await;
                if let Err(err) =
                    record_cloud_armor_state(&self.pool, &mut row, &state, self.now, false).await
                {
                    tracing::warn!(
                        destination = %self.name,
                        error = %err.message(),
                        "CloudArmorDestination: could not record initial setup status"
                    );
                }
            }
            *self.cached_state.lock().await = Some(state);
            return Ok(());
        }

        self.keeper
            .lock()
            .await
            .rewrite_if_needed()
            .await
            .map_err(|e| DestinationError::with_reason(e.reason))?;
        Ok(())
    }

    fn supports(
        &self,
        _indicator_type: IndicatorType,
        action: Action,
        value: &str,
    ) -> SupportVerdict {
        match Self::why_not(action, value) {
            Some(reason) => SupportVerdict::Unsupported {
                reason: reason.fill_english(),
                reason_sentence: Some(reason),
            },
            None => SupportVerdict::Supported,
        }
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        let state = self.read_state(false).await?;
        Ok(DestinationCapacity {
            limit: Some(state.capacity),
            full_reason: Some(state.full_reason.fill_english()),
            full_sentence: Some(state.full_reason),
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let has_cached = self.cached_state.lock().await.is_some();
        let state = self.read_state(!has_cached).await?;
        *self.cached_state.lock().await = None;

        {
            let mut row = self.row.lock().await;
            if let Err(err) =
                record_cloud_armor_state(&self.pool, &mut row, &state, self.now, false).await
            {
                tracing::warn!(
                    destination = %self.name,
                    error = %err.message(),
                    "CloudArmorDestination: could not record policy status"
                );
            }
        }

        Ok(state
            .held
            .into_iter()
            .map(|item| {
                let not_in_force_reason = item.not_in_force.as_ref().map(|r| r.fill_english());
                HeldItem {
                    value: item.value,
                    action: Action::Block.as_str().to_string(),
                    provider_ref: Some(item.holder),
                    confirmed_at: None,
                    is_propagating: false,
                    expires_at: None,
                    not_in_force_reason,
                    not_in_force_sentence: item.not_in_force,
                }
            })
            .collect())
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(self.update(entries, &[]).await?.0)
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(self.update(&[], items).await?.1)
    }

    async fn update(
        &self,
        add: &[BlockEntry],
        remove: &[HeldItem],
    ) -> Result<(Vec<WriteResult>, Vec<WriteResult>), DestinationError> {
        let mut refused = Vec::new();
        let mut add_values = Vec::new();

        for entry in add {
            if let Some(reason) = Self::why_not(entry.action, &entry.value) {
                refused.push(WriteResult {
                    value: entry.value.clone(),
                    action: entry.action.as_str().to_string(),
                    is_done: false,
                    provider_ref: None,
                    error: Some(reason.fill_english()),
                    error_sentence: Some(reason),
                });
            } else {
                add_values.push(entry.value.clone());
            }
        }

        let remove_values: Vec<String> = remove.iter().map(|i| i.value.clone()).collect();
        let (written_add, written_remove) = self
            .keeper
            .lock()
            .await
            .change(&add_values, &remove_values)
            .await;
        *self.cached_state.lock().await = None;

        let map_result = |r: crate::security_cloud_waf::gcp::CloudArmorWriteResult| WriteResult {
            value: r.value,
            action: Action::Block.as_str().to_string(),
            is_done: r.is_done,
            provider_ref: r.holder,
            error: r.reason.as_ref().map(|x| x.fill_english()),
            error_sentence: r.reason,
        };

        let mut applied: Vec<WriteResult> = written_add.into_iter().map(map_result).collect();
        applied.extend(refused);
        let removed: Vec<WriteResult> = written_remove.into_iter().map(map_result).collect();
        Ok((applied, removed))
    }
}

/// Lists Google Cloud Armor destinations for `project_id`.
pub async fn find_cloud_armor_destinations(
    pool: &PgPool,
    clouds: &Arc<Clouds>,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows: Vec<CloudWafRow> = load_project_cloud_wafs(pool, project_id)
        .await
        .map_err(|e| e.message().to_string())?
        .into_iter()
        .filter(|r| r.cloud_provider == "gcp")
        .collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let conn_ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|r| r.cloud_connection_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let conns = load_cloud_connections(
        pool,
        project_id,
        &conn_ids,
        encryption_secret,
        previous_encryption_secret,
    )
    .await?;

    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::new();
    for row in rows {
        let Some(conn_id) = row.cloud_connection_id else {
            continue;
        };
        let Some(conn) = conns.get(&conn_id) else {
            continue;
        };
        let Some(policy): Option<CloudArmorPolicyRef> = parse_cloud_armor_policy_id(&row.waf_id)
        else {
            continue;
        };
        let display = if row.name.is_empty() {
            policy.name.clone()
        } else {
            row.name.clone()
        };
        let details = row
            .rule_details
            .as_ref()
            .and_then(CloudArmorRuleDetails::from_json);
        let keeper = CloudArmorPolicyBlocklist::new(
            Arc::clone(clouds),
            conn.settings.clone(),
            policy.clone(),
            display.clone(),
            project_suffix(&project_id.to_string()),
            row.client_address,
            details,
        );
        let lock_key = cloud_armor_lock_key(project_id, &policy);
        out.push(Box::new(CloudArmorDestination {
            pool: pool.clone(),
            key: format!("CloudArmor:{}", row.id),
            lock_key,
            name: format!("Cloud Armor ({display})"),
            connection_id: Some(conn_id),
            row: Mutex::new(row),
            keeper: Mutex::new(keeper),
            cached_state: Mutex::new(None),
            now,
        }));
    }
    Ok(out)
}
