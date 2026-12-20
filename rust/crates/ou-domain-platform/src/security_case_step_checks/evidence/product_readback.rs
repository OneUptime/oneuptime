//! External product read-back for containment, account credentials/MFA, and account changes
//! (`ContainmentState.ts`, `AccountFixState.ts`, `AccountChangesState.ts`,
//! `AccountChangeReadBack.ts`).

use crate::security_case_step_checks::evidence::aws_iam::read_aws_account_changes;
use crate::security_case_step_checks::helpers::{
    AccountChange, AccountChangeKind, AccountChangeProvider,
};
use crate::security_case_step_checks::types::{
    AccountChangeAnswer, AccountChangeFacts, AccountChangeState, AccountChangeUnknownReason,
    AccountChangesReading, AccountFixFacts, AccountFixReading, AccountProductAnswer,
    ContainmentProductAnswer, ContainmentStateReading, EvidenceReadError, ProductContainment,
    ProductContainmentHow, ProductContainmentReading,
};
use crate::security_data_hooks::common::{id_of, select, table, text_of};
use chrono::{DateTime, Utc};
use ou_db_pg::{InteractionProps, PgRow, PgService};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_security_connectors::containment::entra_id::{
    entra_id_user_url, EntraIdResponseClient, ENTRA_ID_MFA_METHOD_TYPES,
};
use ou_security_connectors::containment::google_workspace::{
    GoogleWorkspaceResponseClient, GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE,
};
use ou_security_connectors::containment::okta::{okta_user_url, OktaResponseClient};
use ou_security_connectors::containment::{
    product_name, read_account_credentials, read_account_mfa, read_state,
    ProductContainment as ConnProductContainment,
    ProductContainmentHow as ConnProductContainmentHow,
};
use ou_security_connectors::settings::parse_json_object;
use ou_security_connectors::{setting_text, ConnectorSettings, ConnectorTransport, Provider};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Maximum kept events read from `SecurityCaseEvidence` (`ACCOUNT_CHANGES_KEPT_EVENTS_MAX`).
pub const ACCOUNT_CHANGES_KEPT_EVENTS_MAX: i64 = 100;
/// Entra ID authentication-method timestamp leeway (`ENTRA_ID_METHOD_ADDED_LEEWAY_MS`).
pub const ENTRA_ID_METHOD_ADDED_LEEWAY_MS: i64 = 5 * 60 * 1000;

const CONNECTION_LIMIT: usize = 10;
const CONNECTION_COLUMNS: [&str; 6] = [
    "_id",
    "name",
    "provider",
    "config",
    "secrets",
    "alertingOnly",
];

const USER_STATE_PROVIDERS: [Provider; 3] = [
    Provider::OktaSystemLog,
    Provider::MicrosoftEntraId,
    Provider::GoogleWorkspace,
];

const HOST_STATE_PROVIDERS: [Provider; 2] =
    [Provider::CrowdStrikeFalcon, Provider::MicrosoftDefenderXdr];

const OKTA_GONE_STATUSES: [&str; 2] = ["DEPROVISIONED", "SUSPENDED"];

const JS_ENCODE_URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

struct EnabledConnection {
    id: String,
    provider: Provider,
    settings: Result<ConnectorSettings, String>,
}

fn provider_for_account_change(provider: AccountChangeProvider) -> Option<Provider> {
    match provider {
        AccountChangeProvider::Okta => Some(Provider::OktaSystemLog),
        AccountChangeProvider::EntraId => Some(Provider::MicrosoftEntraId),
        AccountChangeProvider::GoogleWorkspace => Some(Provider::GoogleWorkspace),
        AccountChangeProvider::Aws => None,
    }
}

async fn load_enabled_connections(
    service: &PgService,
    project_id: Uuid,
    providers: &[Provider],
) -> Result<Vec<EnabledConnection>, EvidenceReadError> {
    if providers.is_empty() {
        return Ok(Vec::new());
    }
    let tbl =
        table("SecurityEventConnection").map_err(|e| EvidenceReadError::Failed(e.to_string()))?;
    let provider_values: Vec<Value> = providers
        .iter()
        .map(|p| Value::String(p.as_str().to_string()))
        .collect();
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "provider".to_string(),
        json!({ "_type": "Includes", "value": provider_values }),
    );
    query.insert("isEnabled".to_string(), Value::Bool(true));
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    let rows: Vec<PgRow> = service
        .find_by(
            tbl,
            query,
            Some(&select(&CONNECTION_COLUMNS)),
            None,
            0,
            CONNECTION_LIMIT as u32,
            &props,
            false,
        )
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))?
        .rows;

    let mut out = Vec::new();
    for row in rows {
        let Some(provider) = text_of(&row, "provider").and_then(Provider::parse) else {
            continue;
        };
        let id = id_of(&row, "_id").unwrap_or_default();
        let settings = (|| -> Result<ConnectorSettings, String> {
            Ok(ConnectorSettings {
                provider,
                config: parse_json_object(row.get("config"), "Configuration")?,
                secrets: parse_json_object(row.get("secrets"), "Credentials")?,
                alerting_only: row.get("alertingOnly") != Some(&Value::Bool(false)),
                blocking: None,
            })
        })();
        out.push(EnabledConnection {
            id,
            provider,
            settings,
        });
    }
    Ok(out)
}

fn map_containment(value: ConnProductContainment) -> ProductContainment {
    match value {
        ConnProductContainment::Contained => ProductContainment::Contained,
        ConnProductContainment::Pending => ProductContainment::Pending,
        ConnProductContainment::NotContained => ProductContainment::NotContained,
        ConnProductContainment::NotFound => ProductContainment::NotFound,
    }
}

fn map_containment_how(value: ConnProductContainmentHow) -> ProductContainmentHow {
    match value {
        ConnProductContainmentHow::Suspended => ProductContainmentHow::Suspended,
        ConnProductContainmentHow::Disabled => ProductContainmentHow::Disabled,
        ConnProductContainmentHow::NetworkContained => ProductContainmentHow::NetworkContained,
        ConnProductContainmentHow::Isolated => ProductContainmentHow::Isolated,
        ConnProductContainmentHow::Quarantined => ProductContainmentHow::Quarantined,
    }
}

async fn read_containment(
    service: &PgService,
    transport: Arc<dyn ConnectorTransport>,
    project_id: Uuid,
    value: &str,
    providers: &[Provider],
) -> Result<ContainmentStateReading, EvidenceReadError> {
    let connections = load_enabled_connections(service, project_id, providers).await?;
    let mut answers = Vec::with_capacity(connections.len());
    for conn in connections {
        let provider_label = product_name(conn.provider).to_string();
        match conn.settings {
            Err(err) => answers.push(ContainmentProductAnswer {
                provider: provider_label,
                reading: None,
                error: Some(err),
            }),
            Ok(settings) => match read_state(&settings, value, Arc::clone(&transport)).await {
                Ok(reading) => answers.push(ContainmentProductAnswer {
                    provider: provider_label,
                    reading: Some(ProductContainmentReading {
                        provider: reading.provider.to_string(),
                        containment: map_containment(reading.containment),
                        how: reading.how.map(map_containment_how),
                        since: reading.since,
                        sessions_ended_at: reading.sessions_ended_at,
                        url: reading.url,
                    }),
                    error: None,
                }),
                Err(err) => answers.push(ContainmentProductAnswer {
                    provider: provider_label,
                    reading: None,
                    error: Some(err.message().to_string()),
                }),
            },
        }
    }
    Ok(ContainmentStateReading { answers })
}

/// Reads user containment across Okta, Microsoft Entra ID, and Google Workspace (`ContainmentState.readUser`).
pub async fn read_user_containment(
    service: &PgService,
    transport: Arc<dyn ConnectorTransport>,
    project_id: Uuid,
    value: &str,
) -> Result<ContainmentStateReading, EvidenceReadError> {
    read_containment(service, transport, project_id, value, &USER_STATE_PROVIDERS).await
}

/// Reads host containment across CrowdStrike Falcon and Microsoft Defender (`ContainmentState.readHost`).
pub async fn read_host_containment(
    service: &PgService,
    transport: Arc<dyn ConnectorTransport>,
    project_id: Uuid,
    value: &str,
) -> Result<ContainmentStateReading, EvidenceReadError> {
    read_containment(service, transport, project_id, value, &HOST_STATE_PROVIDERS).await
}

/// Reads account password/session reset state across identity connections (`AccountFixState.readCredentials`).
pub async fn read_account_credentials_state(
    service: &PgService,
    transport: Arc<dyn ConnectorTransport>,
    project_id: Uuid,
    value: &str,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<AccountFixReading, EvidenceReadError> {
    let connections = load_enabled_connections(service, project_id, &USER_STATE_PROVIDERS).await?;
    let mut answers = Vec::with_capacity(connections.len());
    for conn in connections {
        let provider_label = product_name(conn.provider).to_string();
        match conn.settings {
            Err(err) => answers.push(AccountProductAnswer {
                provider: provider_label,
                facts: None,
                error: Some(err),
            }),
            Ok(settings) => {
                match read_account_credentials(&settings, value, since, now, Arc::clone(&transport))
                    .await
                {
                    Ok(facts) => answers.push(AccountProductAnswer {
                        provider: provider_label,
                        facts: facts.map(|f| AccountFixFacts {
                            provider: f.provider.to_string(),
                            can_tell_password: f.can_tell_password,
                            password_changed_at: f.password_changed_at,
                            sessions_ended_at: f.sessions_ended_at,
                            has_mfa: f.has_mfa,
                            url: f.url,
                        }),
                        error: None,
                    }),
                    Err(err) => answers.push(AccountProductAnswer {
                        provider: provider_label,
                        facts: None,
                        error: Some(err.message().to_string()),
                    }),
                }
            }
        }
    }
    Ok(AccountFixReading { answers })
}

/// Reads account MFA state across identity connections (`AccountFixState.readMfa`).
pub async fn read_account_mfa_state(
    service: &PgService,
    transport: Arc<dyn ConnectorTransport>,
    project_id: Uuid,
    value: &str,
) -> Result<AccountFixReading, EvidenceReadError> {
    let connections = load_enabled_connections(service, project_id, &USER_STATE_PROVIDERS).await?;
    let mut answers = Vec::with_capacity(connections.len());
    for conn in connections {
        let provider_label = product_name(conn.provider).to_string();
        match conn.settings {
            Err(err) => answers.push(AccountProductAnswer {
                provider: provider_label,
                facts: None,
                error: Some(err),
            }),
            Ok(settings) => {
                match read_account_mfa(&settings, value, Arc::clone(&transport)).await {
                    Ok(facts) => answers.push(AccountProductAnswer {
                        provider: provider_label,
                        facts: facts.map(|f| AccountFixFacts {
                            provider: f.provider.to_string(),
                            can_tell_password: f.can_tell_password,
                            password_changed_at: f.password_changed_at,
                            sessions_ended_at: f.sessions_ended_at,
                            has_mfa: f.has_mfa,
                            url: f.url,
                        }),
                        error: None,
                    }),
                    Err(err) => answers.push(AccountProductAnswer {
                        provider: provider_label,
                        facts: None,
                        error: Some(err.message().to_string()),
                    }),
                }
            }
        }
    }
    Ok(AccountFixReading { answers })
}

/// Reads kept event snapshots on `SecurityCaseEvidence` (`AccountChangesState.readKeptEvents`).
pub async fn read_kept_events(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Vec<Value>, EvidenceReadError> {
    let rows = sqlx::query(
        r#"SELECT "eventSnapshot"
           FROM "SecurityCaseEvidence"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "kind" = 'Event'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .bind(ACCOUNT_CHANGES_KEPT_EVENTS_MAX)
    .fetch_all(pool)
    .await
    .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        let snap: Option<Value> = row.try_get("eventSnapshot").ok().flatten();
        if let Some(val) = snap.filter(Value::is_object) {
            out.push(val);
        }
    }
    Ok(out)
}

fn state_weight(state: AccountChangeState) -> u8 {
    match state {
        AccountChangeState::StillThere => 3,
        AccountChangeState::Unknown => 2,
        AccountChangeState::Undone => 1,
    }
}

fn same_text(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

fn make_facts(
    provider: &str,
    state: AccountChangeState,
    url: Option<String>,
) -> AccountChangeFacts {
    AccountChangeFacts {
        provider: provider.to_string(),
        state,
        reason: None,
        policy_document: None,
        is_account_gone: false,
        holding: Vec::new(),
        trusted: Vec::new(),
        providers: Vec::new(),
        url,
    }
}

async fn read_account_change_in_okta(
    settings: &ConnectorSettings,
    change: &AccountChange,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Option<AccountChangeFacts>, String> {
    let provider = AccountChangeProvider::Okta.as_str();
    let org_url = setting_text(&settings.config, "orgUrl");
    let client = OktaResponseClient::new(
        &org_url,
        setting_text(&settings.secrets, "apiToken"),
        transport,
    )
    .map_err(|e| e.message().to_string())?;

    let mut user = if !change.account_id.is_empty() {
        client
            .find_user(&change.account_id)
            .await
            .map_err(|e| e.message().to_string())?
    } else {
        None
    };
    if user.is_none() {
        user = client
            .find_user(&change.account)
            .await
            .map_err(|e| e.message().to_string())?;
    }
    let Some(user) = user else {
        if !change.account_id.is_empty() {
            let mut f = make_facts(provider, AccountChangeState::Undone, None);
            f.is_account_gone = true;
            return Ok(Some(f));
        }
        return Ok(None);
    };

    let url = okta_user_url(&org_url, &user.id);
    let facts = |state: AccountChangeState| make_facts(provider, state, url.clone());

    match change.kind {
        AccountChangeKind::Account => {
            let upper = user.status.to_ascii_uppercase();
            Ok(Some(facts(
                if OKTA_GONE_STATUSES.contains(&upper.as_str()) {
                    AccountChangeState::Undone
                } else {
                    AccountChangeState::StillThere
                },
            )))
        }
        AccountChangeKind::Group => {
            if change.object_id.is_empty() && change.object_name.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            let groups = client
                .list_groups(&user)
                .await
                .map_err(|e| e.message().to_string())?;
            let is_there = groups.iter().any(|g| {
                if !change.object_id.is_empty() {
                    g.id == change.object_id
                } else {
                    same_text(&g.name, &change.object_name)
                }
            });
            Ok(Some(facts(if is_there {
                AccountChangeState::StillThere
            } else {
                AccountChangeState::Undone
            })))
        }
        AccountChangeKind::AdminRole => {
            let roles = client
                .list_roles(&user)
                .await
                .map_err(|e| e.message().to_string())?;
            if roles.is_empty() {
                return Ok(Some(facts(AccountChangeState::Undone)));
            }
            let granted: Vec<&str> = change
                .object_name
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let is_there = roles
                .iter()
                .any(|role| granted.iter().any(|label| same_text(&role.name, label)));
            if is_there {
                Ok(Some(facts(AccountChangeState::StillThere)))
            } else {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
                f.holding = roles
                    .into_iter()
                    .map(|r| r.name)
                    .filter(|n| !n.is_empty())
                    .take(5)
                    .collect();
                Ok(Some(f))
            }
        }
        AccountChangeKind::MfaDevice => {
            let active: Vec<_> = client
                .list_factors(&user)
                .await
                .map_err(|e| e.message().to_string())?
                .into_iter()
                .filter(|f| f.status.eq_ignore_ascii_case("ACTIVE"))
                .collect();
            if !change.object_id.is_empty() {
                let is_there = active.iter().any(|f| f.id == change.object_id);
                return Ok(Some(facts(if is_there {
                    AccountChangeState::StillThere
                } else {
                    AccountChangeState::Undone
                })));
            }
            if active.is_empty() {
                Ok(Some(facts(AccountChangeState::Undone)))
            } else {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
                f.holding = active
                    .into_iter()
                    .map(|x| x.name)
                    .filter(|n| !n.is_empty())
                    .take(5)
                    .collect();
                Ok(Some(f))
            }
        }
        AccountChangeKind::App => {
            if change.object_id.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            let assigned = client
                .is_app_assigned(&change.object_id, &user)
                .await
                .map_err(|e| e.message().to_string())?;
            Ok(Some(facts(if assigned {
                AccountChangeState::StillThere
            } else {
                AccountChangeState::Undone
            })))
        }
        AccountChangeKind::Key => {
            if change.object_id.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            let has_tok = client
                .has_api_token(&change.object_id)
                .await
                .map_err(|e| e.message().to_string())?;
            Ok(Some(facts(if has_tok {
                AccountChangeState::StillThere
            } else {
                AccountChangeState::Undone
            })))
        }
        _ => {
            let mut f = facts(AccountChangeState::Unknown);
            f.reason = Some(AccountChangeUnknownReason::NotReadBack);
            Ok(Some(f))
        }
    }
}

async fn read_account_change_in_entra_id(
    settings: &ConnectorSettings,
    change: &AccountChange,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Option<AccountChangeFacts>, String> {
    let provider = AccountChangeProvider::EntraId.as_str();
    let cloud = {
        let c = setting_text(&settings.config, "cloud");
        if c.is_empty() {
            "public".to_string()
        } else {
            c
        }
    };
    let client = EntraIdResponseClient::new(
        setting_text(&settings.config, "tenantId"),
        setting_text(&settings.config, "clientId"),
        setting_text(&settings.secrets, "clientSecret"),
        &cloud,
        transport,
    )
    .map_err(|e| e.message().to_string())?;

    if change.kind == AccountChangeKind::Key {
        if change.account_id.is_empty() {
            let mut f = make_facts(provider, AccountChangeState::Unknown, None);
            f.reason = Some(AccountChangeUnknownReason::NotNamed);
            return Ok(Some(f));
        }
        let owner_type = if change.owner_type == "Application" {
            "Application"
        } else {
            "ServicePrincipal"
        };
        let Some(key_ids) = client
            .read_app_key_ids(owner_type, &change.account_id)
            .await
            .map_err(|e| e.message().to_string())?
        else {
            let mut f = make_facts(provider, AccountChangeState::Undone, None);
            f.is_account_gone = true;
            return Ok(Some(f));
        };
        if change.object_id.is_empty() {
            if key_ids.is_empty() {
                return Ok(Some(make_facts(provider, AccountChangeState::Undone, None)));
            }
            let mut f = make_facts(provider, AccountChangeState::Unknown, None);
            f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
            return Ok(Some(f));
        }
        let wanted = change.object_id.to_ascii_lowercase();
        return Ok(Some(make_facts(
            provider,
            if key_ids.contains(&wanted) {
                AccountChangeState::StillThere
            } else {
                AccountChangeState::Undone
            },
            None,
        )));
    }

    let mut user = if !change.account_id.is_empty() {
        client
            .find_user(&change.account_id)
            .await
            .map_err(|e| e.message().to_string())?
    } else {
        None
    };
    if user.is_none() {
        user = client
            .find_user(&change.account)
            .await
            .map_err(|e| e.message().to_string())?;
    }
    let Some(user) = user else {
        if !change.account_id.is_empty() {
            let mut f = make_facts(provider, AccountChangeState::Undone, None);
            f.is_account_gone = true;
            return Ok(Some(f));
        }
        return Ok(None);
    };

    let url = entra_id_user_url(&cloud, &user.id);
    let facts = |state: AccountChangeState| make_facts(provider, state, url.clone());
    let has = |is_there: bool| {
        facts(if is_there {
            AccountChangeState::StillThere
        } else {
            AccountChangeState::Undone
        })
    };

    match change.kind {
        AccountChangeKind::Account => Ok(Some(has(user.account_enabled))),
        AccountChangeKind::AdminRole => {
            if change.object_id.is_empty() && change.object_name.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            let roles = client
                .list_directory_roles(&user)
                .await
                .map_err(|e| e.message().to_string())?;
            let id = change.object_id.to_ascii_lowercase();
            let is_there = roles.iter().any(|r| {
                if !id.is_empty() {
                    r.template_id == id || r.id == id
                } else {
                    same_text(&r.name, &change.object_name)
                }
            });
            Ok(Some(has(is_there)))
        }
        AccountChangeKind::Group => {
            if change.object_id.is_empty() && change.object_name.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            let groups = client
                .list_groups(&user)
                .await
                .map_err(|e| e.message().to_string())?;
            let id = change.object_id.to_ascii_lowercase();
            let is_there = groups.iter().any(|g| {
                if !id.is_empty() {
                    g.id == id
                } else {
                    same_text(&g.name, &change.object_name)
                }
            });
            Ok(Some(has(is_there)))
        }
        AccountChangeKind::App => {
            if change.object_id.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            let assignments = client
                .list_app_role_assignments(&user)
                .await
                .map_err(|e| e.message().to_string())?;
            let obj_id = change.object_id.to_ascii_lowercase();
            let detail_id = change.detail_id.to_ascii_lowercase();
            let is_there = assignments.iter().any(|a| {
                a.template_id == obj_id && (detail_id.is_empty() || a.app_role_id == detail_id)
            });
            Ok(Some(has(is_there)))
        }
        AccountChangeKind::MfaDevice => {
            let changed_at = DateTime::parse_from_rfc3339(&change.time).ok();
            let methods: Vec<_> = client
                .list_authentication_methods(&user)
                .await
                .map_err(|e| e.message().to_string())?
                .into_iter()
                .filter(|m| ENTRA_ID_MFA_METHOD_TYPES.contains(&m.object_type.as_str()))
                .collect();
            let added: Vec<_> = methods
                .iter()
                .filter(|m| {
                    matches!(
                        (m.created_at, changed_at),
                        (Some(c), Some(at))
                            if c.timestamp_millis() >= at.timestamp_millis() - ENTRA_ID_METHOD_ADDED_LEEWAY_MS
                    )
                })
                .collect();
            if !added.is_empty() {
                let mut f = facts(AccountChangeState::StillThere);
                f.holding = added
                    .into_iter()
                    .map(|m| m.name.clone())
                    .filter(|n| !n.is_empty())
                    .take(5)
                    .collect();
                return Ok(Some(f));
            }
            let undated: Vec<_> = methods.iter().filter(|m| m.created_at.is_none()).collect();
            if !undated.is_empty() || changed_at.is_none() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
                f.holding = undated
                    .into_iter()
                    .map(|m| m.name.clone())
                    .filter(|n| !n.is_empty())
                    .take(5)
                    .collect();
                Ok(Some(f))
            } else {
                Ok(Some(facts(AccountChangeState::Undone)))
            }
        }
        _ => {
            let mut f = facts(AccountChangeState::Unknown);
            f.reason = Some(AccountChangeUnknownReason::NotReadBack);
            Ok(Some(f))
        }
    }
}

async fn read_account_change_in_google_workspace(
    settings: &ConnectorSettings,
    change: &AccountChange,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Option<AccountChangeFacts>, String> {
    let provider = AccountChangeProvider::GoogleWorkspace.as_str();
    let client = GoogleWorkspaceResponseClient::new(
        setting_text(&settings.secrets, "serviceAccountJson"),
        setting_text(&settings.config, "adminEmail"),
        transport,
    );
    let Some(user) = client
        .find_user(&change.account)
        .await
        .map_err(|e| e.message().to_string())?
    else {
        return Ok(None);
    };

    let url = Some(format!(
        "https://admin.google.com/ac/users/{}",
        utf8_percent_encode(&user.id, JS_ENCODE_URI_COMPONENT)
    ));
    let facts = |state: AccountChangeState| make_facts(provider, state, url.clone());

    match change.kind {
        AccountChangeKind::Account => Ok(Some(facts(if user.suspended {
            AccountChangeState::Undone
        } else {
            AccountChangeState::StillThere
        }))),
        AccountChangeKind::AdminRole => {
            if change.object_id == "SUPER_ADMIN" {
                return Ok(Some(facts(if user.is_admin {
                    AccountChangeState::StillThere
                } else {
                    AccountChangeState::Undone
                })));
            }
            if user.is_admin || user.is_delegated_admin {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
                Ok(Some(f))
            } else {
                Ok(Some(facts(AccountChangeState::Undone)))
            }
        }
        AccountChangeKind::App => {
            if change.object_id.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            let has_tok = client
                .has_token(&user, &change.object_id)
                .await
                .map_err(|e| e.message().to_string())?;
            Ok(Some(facts(if has_tok {
                AccountChangeState::StillThere
            } else {
                AccountChangeState::Undone
            })))
        }
        AccountChangeKind::MfaDevice => {
            if user.is_enrolled_in_2sv {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
                Ok(Some(f))
            } else {
                Ok(Some(facts(AccountChangeState::Undone)))
            }
        }
        AccountChangeKind::Group => {
            if change.object_name.is_empty() {
                let mut f = facts(AccountChangeState::Unknown);
                f.reason = Some(AccountChangeUnknownReason::NotNamed);
                return Ok(Some(f));
            }
            match client.is_group_member(&change.object_name, &user.id).await {
                Ok(is_member) => Ok(Some(facts(if is_member {
                    AccountChangeState::StillThere
                } else {
                    AccountChangeState::Undone
                }))),
                Err(err) if err.code() == Some(GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE) => {
                    let mut f = facts(AccountChangeState::Unknown);
                    f.reason = Some(AccountChangeUnknownReason::NotGranted);
                    Ok(Some(f))
                }
                Err(err) => Err(err.message().to_string()),
            }
        }
        _ => {
            let mut f = facts(AccountChangeState::Unknown);
            f.reason = Some(AccountChangeUnknownReason::NotReadBack);
            Ok(Some(f))
        }
    }
}

/// Reads back every attack account change across Okta, Microsoft Entra ID, Google Workspace,
/// and AWS IAM (`AccountChangesState.read`).
#[allow(clippy::too_many_arguments)]
pub async fn read_account_changes_state(
    pool: &PgPool,
    service: &PgService,
    transport: Arc<dyn ConnectorTransport>,
    clouds: Option<&Arc<Clouds>>,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
    project_id: Uuid,
    changes: &[AccountChange],
) -> Result<AccountChangesReading, EvidenceReadError> {
    let aws_answers = read_aws_account_changes(
        pool,
        clouds,
        encryption_secret,
        previous_encryption_secret,
        project_id,
        changes,
    )
    .await;
    let mut next_aws = 0usize;

    let mut needed_providers: Vec<Provider> = Vec::new();
    let mut seen_providers: HashSet<Provider> = HashSet::new();
    for change in changes {
        if let Some(p) = provider_for_account_change(change.provider) {
            if seen_providers.insert(p) {
                needed_providers.push(p);
            }
        }
    }
    let connections = load_enabled_connections(service, project_id, &needed_providers).await?;
    let mut by_provider: HashMap<Provider, Vec<&EnabledConnection>> = HashMap::new();
    for conn in &connections {
        by_provider.entry(conn.provider).or_default().push(conn);
    }

    let mut answers = Vec::with_capacity(changes.len());
    for change in changes {
        if change.provider == AccountChangeProvider::Aws {
            if let Some(ans) = aws_answers.get(next_aws) {
                answers.push(ans.clone());
            } else {
                answers.push(AccountChangeAnswer {
                    change: change.clone(),
                    facts: None,
                    error: None,
                    has_connection: false,
                    reader: None,
                    connection_id: None,
                });
            }
            next_aws += 1;
            continue;
        }

        let of_product = provider_for_account_change(change.provider)
            .and_then(|p| by_provider.get(&p))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut facts: Option<AccountChangeFacts> = None;
        let mut answered_by: Option<String> = None;
        let mut last_error: Option<String> = None;

        for conn in of_product {
            let settings = match &conn.settings {
                Ok(s) => s,
                Err(err) => {
                    last_error = Some(err.clone());
                    continue;
                }
            };
            let res = match conn.provider {
                Provider::OktaSystemLog => {
                    read_account_change_in_okta(settings, change, Arc::clone(&transport)).await
                }
                Provider::MicrosoftEntraId => {
                    read_account_change_in_entra_id(settings, change, Arc::clone(&transport)).await
                }
                Provider::GoogleWorkspace => {
                    read_account_change_in_google_workspace(
                        settings,
                        change,
                        Arc::clone(&transport),
                    )
                    .await
                }
                _ => Err(format!(
                    "OneUptime cannot read an account's changes in {}.",
                    product_name(conn.provider)
                )),
            };
            match res {
                Ok(Some(found)) => {
                    let should_take = facts
                        .as_ref()
                        .is_none_or(|prev| state_weight(found.state) > state_weight(prev.state));
                    if should_take {
                        facts = Some(found);
                        if !conn.id.is_empty() {
                            answered_by = Some(conn.id.clone());
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    last_error = Some(err);
                }
            }
        }

        answers.push(AccountChangeAnswer {
            change: change.clone(),
            facts,
            error: last_error,
            has_connection: !of_product.is_empty(),
            reader: None,
            connection_id: answered_by,
        });
    }

    Ok(AccountChangesReading { answers })
}
