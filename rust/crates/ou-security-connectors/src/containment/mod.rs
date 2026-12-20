//! External containment, undo, and state read-back across Okta, CrowdStrike Falcon,
//! Microsoft Defender, NeuVector, Microsoft Entra ID, and Google Workspace
//! (`SecurityPlaybookContainment.ts`).

pub mod crowdstrike;
pub mod defender;
pub mod entra_id;
pub mod google_workspace;
pub mod neuvector;
pub mod okta;

use crate::catalog::Provider;
use crate::transport::ConnectorTransport;
use crate::{setting_text, ConnectorError, ConnectorSettings};
use chrono::{DateTime, Utc};
use crowdstrike::{falcon_console_url, CrowdStrikeResponseClient};
use defender::{portal_host_for_cloud, DefenderResponseClient};
use entra_id::{entra_id_user_url, EntraIdContainmentOutcome, EntraIdResponseClient};
use google_workspace::{GoogleWorkspaceContainmentOutcome, GoogleWorkspaceResponseClient};
use neuvector::{
    NeuVectorContainmentOutcome, NeuVectorResponseClient, NeuVectorWorkloadLookupResult,
};
use okta::{okta_user_url, OktaContainmentOutcome, OktaResponseClient};
use std::collections::HashMap;
use std::sync::Arc;

/// JS-compatible `encodeURIComponent` for path segments.
pub(crate) fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let is_unreserved = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if is_unreserved {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// OData string literal: single quotes doubled (`odataQuotedValue`).
pub(crate) fn odata_quoted_value(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Isolation mode for Microsoft Defender `Isolate Defender Device` (`DefenderIsolationType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DefenderIsolationType {
    #[default]
    Full,
    Selective,
}

impl DefenderIsolationType {
    /// Parses `"Selective"` -> `Selective`, everything else -> `Full`.
    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("Selective") {
            Self::Selective
        } else {
            Self::Full
        }
    }

    /// Wire value expected by Microsoft Defender's isolate API.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::Selective => "Selective",
        }
    }

    /// Lowercase word shown in target detail (`"full"` or `"selective"`).
    pub const fn lower(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Selective => "selective",
        }
    }
}

/// External containment and undo playbook actions acting through a `SecurityEventConnection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainmentAction {
    SuspendOktaUser,
    UnsuspendOktaUser,
    EndOktaSessions,
    ContainCrowdStrikeHost,
    LiftCrowdStrikeContainment,
    IsolateDefenderDevice,
    ReleaseDefenderDevice,
    QuarantineNeuVectorWorkload,
    UnquarantineNeuVectorWorkload,
    DisableEntraIdUser,
    EnableEntraIdUser,
    SignOutEntraIdUser,
    SuspendGoogleWorkspaceUser,
    UnsuspendGoogleWorkspaceUser,
    SignOutGoogleWorkspaceUser,
}

impl ContainmentAction {
    /// Parses a stored `SecurityPlaybookActionType` string.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "Suspend Okta User" => Self::SuspendOktaUser,
            "Unsuspend Okta User" => Self::UnsuspendOktaUser,
            "End Okta Sessions" => Self::EndOktaSessions,
            "Contain CrowdStrike Host" => Self::ContainCrowdStrikeHost,
            "Lift CrowdStrike Containment" => Self::LiftCrowdStrikeContainment,
            "Isolate Defender Device" => Self::IsolateDefenderDevice,
            "Release Defender Device" => Self::ReleaseDefenderDevice,
            "Quarantine NeuVector Workload" => Self::QuarantineNeuVectorWorkload,
            "Unquarantine NeuVector Workload" => Self::UnquarantineNeuVectorWorkload,
            "Disable Entra ID User" => Self::DisableEntraIdUser,
            "Enable Entra ID User" => Self::EnableEntraIdUser,
            "Sign Out Entra ID User" => Self::SignOutEntraIdUser,
            "Suspend Google Workspace User" => Self::SuspendGoogleWorkspaceUser,
            "Unsuspend Google Workspace User" => Self::UnsuspendGoogleWorkspaceUser,
            "Sign Out Google Workspace User" => Self::SignOutGoogleWorkspaceUser,
            _ => return None,
        })
    }

    /// Stored action string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SuspendOktaUser => "Suspend Okta User",
            Self::UnsuspendOktaUser => "Unsuspend Okta User",
            Self::EndOktaSessions => "End Okta Sessions",
            Self::ContainCrowdStrikeHost => "Contain CrowdStrike Host",
            Self::LiftCrowdStrikeContainment => "Lift CrowdStrike Containment",
            Self::IsolateDefenderDevice => "Isolate Defender Device",
            Self::ReleaseDefenderDevice => "Release Defender Device",
            Self::QuarantineNeuVectorWorkload => "Quarantine NeuVector Workload",
            Self::UnquarantineNeuVectorWorkload => "Unquarantine NeuVector Workload",
            Self::DisableEntraIdUser => "Disable Entra ID User",
            Self::EnableEntraIdUser => "Enable Entra ID User",
            Self::SignOutEntraIdUser => "Sign Out Entra ID User",
            Self::SuspendGoogleWorkspaceUser => "Suspend Google Workspace User",
            Self::UnsuspendGoogleWorkspaceUser => "Unsuspend Google Workspace User",
            Self::SignOutGoogleWorkspaceUser => "Sign Out Google Workspace User",
        }
    }

    /// Human-readable step title matching `SecurityPlaybookAction` catalog.
    pub const fn title(self) -> &'static str {
        match self {
            Self::SuspendOktaUser => "Suspend the user in Okta",
            Self::UnsuspendOktaUser => "Unsuspend the user in Okta",
            Self::EndOktaSessions => "End the user's Okta sessions",
            Self::ContainCrowdStrikeHost => "Contain the host in CrowdStrike",
            Self::LiftCrowdStrikeContainment => "Lift containment in CrowdStrike",
            Self::IsolateDefenderDevice => "Isolate the device in Microsoft Defender",
            Self::ReleaseDefenderDevice => "Release the device in Microsoft Defender",
            Self::QuarantineNeuVectorWorkload => "Quarantine the container in NeuVector",
            Self::UnquarantineNeuVectorWorkload => "Release the container in NeuVector",
            Self::DisableEntraIdUser => "Disable the user in Microsoft Entra ID",
            Self::EnableEntraIdUser => "Enable the user in Microsoft Entra ID",
            Self::SignOutEntraIdUser => "Sign the user out of Microsoft Entra ID",
            Self::SuspendGoogleWorkspaceUser => "Suspend the user in Google Workspace",
            Self::UnsuspendGoogleWorkspaceUser => "Unsuspend the user in Google Workspace",
            Self::SignOutGoogleWorkspaceUser => "Sign the user out of Google Workspace",
        }
    }

    /// The connector provider this action acts through.
    pub const fn provider(self) -> Provider {
        match self {
            Self::SuspendOktaUser | Self::UnsuspendOktaUser | Self::EndOktaSessions => {
                Provider::OktaSystemLog
            }
            Self::ContainCrowdStrikeHost | Self::LiftCrowdStrikeContainment => {
                Provider::CrowdStrikeFalcon
            }
            Self::IsolateDefenderDevice | Self::ReleaseDefenderDevice => {
                Provider::MicrosoftDefenderXdr
            }
            Self::QuarantineNeuVectorWorkload | Self::UnquarantineNeuVectorWorkload => {
                Provider::NeuVector
            }
            Self::DisableEntraIdUser | Self::EnableEntraIdUser | Self::SignOutEntraIdUser => {
                Provider::MicrosoftEntraId
            }
            Self::SuspendGoogleWorkspaceUser
            | Self::UnsuspendGoogleWorkspaceUser
            | Self::SignOutGoogleWorkspaceUser => Provider::GoogleWorkspace,
        }
    }

    /// The security entity type (`"User"`, `"Host"`, or `"Container"`) this action targets.
    pub const fn entity_type(self) -> &'static str {
        match self {
            Self::SuspendOktaUser
            | Self::UnsuspendOktaUser
            | Self::EndOktaSessions
            | Self::DisableEntraIdUser
            | Self::EnableEntraIdUser
            | Self::SignOutEntraIdUser
            | Self::SuspendGoogleWorkspaceUser
            | Self::UnsuspendGoogleWorkspaceUser
            | Self::SignOutGoogleWorkspaceUser => "User",
            Self::ContainCrowdStrikeHost
            | Self::LiftCrowdStrikeContainment
            | Self::IsolateDefenderDevice
            | Self::ReleaseDefenderDevice => "Host",
            Self::QuarantineNeuVectorWorkload | Self::UnquarantineNeuVectorWorkload => "Container",
        }
    }

    /// The inverse undo action, when this containment action can be reversed (`getSecurityPlaybookUndoAction`).
    pub const fn undo_action(self) -> Option<Self> {
        match self {
            Self::SuspendOktaUser => Some(Self::UnsuspendOktaUser),
            Self::ContainCrowdStrikeHost => Some(Self::LiftCrowdStrikeContainment),
            Self::IsolateDefenderDevice => Some(Self::ReleaseDefenderDevice),
            Self::QuarantineNeuVectorWorkload => Some(Self::UnquarantineNeuVectorWorkload),
            Self::DisableEntraIdUser => Some(Self::EnableEntraIdUser),
            Self::SuspendGoogleWorkspaceUser => Some(Self::UnsuspendGoogleWorkspaceUser),
            _ => None,
        }
    }
}

/// What became of one target in the external product (`ContainmentTargetOutcome.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainmentOutcomeState {
    Done,
    AlreadyDone,
    NotFound,
    Failed,
}

/// Outcome for a single target value (`ContainmentTargetOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainmentTargetOutcome {
    pub state: ContainmentOutcomeState,
    pub detail: String,
}

impl ContainmentTargetOutcome {
    fn done(detail: impl Into<String>) -> Self {
        Self {
            state: ContainmentOutcomeState::Done,
            detail: detail.into(),
        }
    }

    fn already_done(detail: impl Into<String>) -> Self {
        Self {
            state: ContainmentOutcomeState::AlreadyDone,
            detail: detail.into(),
        }
    }

    fn not_found(detail: impl Into<String>) -> Self {
        Self {
            state: ContainmentOutcomeState::NotFound,
            detail: detail.into(),
        }
    }

    fn failed(detail: impl Into<String>) -> Self {
        Self {
            state: ContainmentOutcomeState::Failed,
            detail: detail.into(),
        }
    }
}

/// Where an account or host stands in a product, read back without changing anything (`ProductContainment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductContainment {
    Contained,
    Pending,
    NotContained,
    NotFound,
}

/// How a product holds an account or host back (`ProductContainmentHow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductContainmentHow {
    Suspended,
    Disabled,
    NetworkContained,
    Isolated,
    Quarantined,
}

/// Read-back containment status for one target (`ProductContainmentReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductContainmentReading {
    pub provider: &'static str,
    pub containment: ProductContainment,
    pub how: Option<ProductContainmentHow>,
    pub since: Option<DateTime<Utc>>,
    pub sessions_ended_at: Option<DateTime<Utc>>,
    pub url: Option<String>,
}

/// Account credential/MFA read-back facts for Fix checks (`AccountFixFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFixFacts {
    pub provider: &'static str,
    pub can_tell_password: bool,
    pub password_changed_at: Option<DateTime<Utc>>,
    pub sessions_ended_at: Option<DateTime<Utc>>,
    pub has_mfa: Option<bool>,
    pub url: Option<String>,
}

/// Product display name used in containment read-back (`PRODUCT_NAMES`).
pub const fn product_name(provider: Provider) -> &'static str {
    match provider {
        Provider::OktaSystemLog => "Okta",
        Provider::MicrosoftEntraId => "Microsoft Entra ID",
        Provider::GoogleWorkspace => "Google Workspace",
        Provider::CrowdStrikeFalcon => "CrowdStrike Falcon",
        Provider::MicrosoftDefenderXdr => "Microsoft Defender",
        Provider::NeuVector => "NeuVector",
        _ => provider.as_str(),
    }
}

/// Executes `action` against each value in `values` through `settings` and `transport`,
/// returning a map of `value -> ContainmentTargetOutcome`.
///
/// Setup errors (invalid cloud/URL, missing NeuVector controller) return `Err`; per-target API
/// failures are returned as `ContainmentOutcomeState::Failed` entries in the map.
///
/// # Errors
///
/// When the connection's provider does not match `action` or connection settings are invalid.
pub async fn act_on_targets(
    action: ContainmentAction,
    connection_name: &str,
    settings: &ConnectorSettings,
    values: &[String],
    isolation_type: DefenderIsolationType,
    case_number: &str,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, ConnectorError> {
    if settings.provider != action.provider() {
        return Err(ConnectorError::new(format!(
            "The connection \"{connection_name}\" is not a connection to the product this step acts through."
        )));
    }
    match action.provider() {
        Provider::OktaSystemLog => act_in_okta(action, settings, values, transport).await,
        Provider::CrowdStrikeFalcon => {
            act_in_crowdstrike(action, settings, values, transport).await
        }
        Provider::MicrosoftDefenderXdr => {
            act_in_defender(
                action,
                settings,
                values,
                isolation_type,
                case_number,
                transport,
            )
            .await
        }
        Provider::MicrosoftEntraId => act_in_entra_id(action, settings, values, transport).await,
        Provider::GoogleWorkspace => {
            act_in_google_workspace(action, settings, values, transport).await
        }
        Provider::NeuVector => act_in_neuvector(action, settings, values, transport).await,
        _ => Err(ConnectorError::new(
            "This product cannot contain anything yet.",
        )),
    }
}

/// Releases one contained target using the inverse undo action of `action`
/// (`SecurityPlaybookContainment.undo`).
///
/// # Errors
///
/// When `action` has no undo, the connection provider mismatches, or client setup fails.
pub async fn undo_target(
    action: ContainmentAction,
    connection_name: &str,
    settings: &ConnectorSettings,
    value: &str,
    case_number: &str,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<ContainmentTargetOutcome, ConnectorError> {
    let Some(undo) = action.undo_action() else {
        return Err(ConnectorError::new(format!(
            "Nothing undoes \"{}\".",
            action.as_str()
        )));
    };
    let values = [value.to_owned()];
    let outcomes = act_on_targets(
        undo,
        connection_name,
        settings,
        &values,
        DefenderIsolationType::Full,
        case_number,
        transport,
    )
    .await?;
    Ok(outcomes
        .get(value)
        .cloned()
        .unwrap_or_else(|| ContainmentTargetOutcome::failed("the product said nothing about it")))
}

async fn act_in_okta(
    action: ContainmentAction,
    settings: &ConnectorSettings,
    values: &[String],
    transport: Arc<dyn ConnectorTransport>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, ConnectorError> {
    let org_url = setting_text(&settings.config, "orgUrl");
    let api_token = setting_text(&settings.secrets, "apiToken");
    let client = OktaResponseClient::new(&org_url, api_token, transport)?;
    let mut outcomes = HashMap::new();
    for value in values {
        let outcome = match client.find_user(value).await {
            Err(err) => ContainmentTargetOutcome::failed(err.message()),
            Ok(None) => ContainmentTargetOutcome::not_found("not found in Okta"),
            Ok(Some(user)) => {
                let (res, done, already) = match action {
                    ContainmentAction::SuspendOktaUser => (
                        client.suspend_user(&user).await,
                        "suspended",
                        "already suspended",
                    ),
                    ContainmentAction::UnsuspendOktaUser => (
                        client.unsuspend_user(&user).await,
                        "unsuspended",
                        "not suspended",
                    ),
                    _ => (
                        client.end_sessions(&user).await,
                        "signed out everywhere",
                        "signed out everywhere",
                    ),
                };
                match res {
                    Ok(OktaContainmentOutcome::Done) => ContainmentTargetOutcome::done(done),
                    Ok(OktaContainmentOutcome::AlreadyDone) => {
                        ContainmentTargetOutcome::already_done(already)
                    }
                    Err(err) => ContainmentTargetOutcome::failed(err.message()),
                }
            }
        };
        outcomes.insert(value.clone(), outcome);
    }
    Ok(outcomes)
}

async fn act_in_entra_id(
    action: ContainmentAction,
    settings: &ConnectorSettings,
    values: &[String],
    transport: Arc<dyn ConnectorTransport>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, ConnectorError> {
    let cloud = {
        let c = setting_text(&settings.config, "cloud");
        if c.is_empty() {
            "public".to_owned()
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
    )?;
    let mut outcomes = HashMap::new();
    for value in values {
        let outcome = match client.find_user(value).await {
            Err(err) => ContainmentTargetOutcome::failed(err.message()),
            Ok(None) => ContainmentTargetOutcome::not_found("not found in Microsoft Entra ID"),
            Ok(Some(user)) => {
                let (res, done, already) = match action {
                    ContainmentAction::DisableEntraIdUser => (
                        client.disable_user(&user).await,
                        "disabled",
                        "already disabled",
                    ),
                    ContainmentAction::EnableEntraIdUser => {
                        (client.enable_user(&user).await, "enabled", "not disabled")
                    }
                    _ => (
                        client.sign_out(&user).await,
                        "signed out everywhere",
                        "signed out everywhere",
                    ),
                };
                match res {
                    Ok(EntraIdContainmentOutcome::Done) => ContainmentTargetOutcome::done(done),
                    Ok(EntraIdContainmentOutcome::AlreadyDone) => {
                        ContainmentTargetOutcome::already_done(already)
                    }
                    Err(err) => ContainmentTargetOutcome::failed(err.message()),
                }
            }
        };
        outcomes.insert(value.clone(), outcome);
    }
    Ok(outcomes)
}

async fn act_in_google_workspace(
    action: ContainmentAction,
    settings: &ConnectorSettings,
    values: &[String],
    transport: Arc<dyn ConnectorTransport>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, ConnectorError> {
    let client = GoogleWorkspaceResponseClient::new(
        setting_text(&settings.secrets, "serviceAccountJson"),
        setting_text(&settings.config, "adminEmail"),
        transport,
    );
    let mut outcomes = HashMap::new();
    for value in values {
        let outcome = match client.find_user(value).await {
            Err(err) => ContainmentTargetOutcome::failed(err.message()),
            Ok(None) => ContainmentTargetOutcome::not_found("not found in Google Workspace"),
            Ok(Some(user)) => {
                let (res, done, already) = match action {
                    ContainmentAction::SuspendGoogleWorkspaceUser => (
                        client.suspend_user(&user).await,
                        "suspended",
                        "already suspended",
                    ),
                    ContainmentAction::UnsuspendGoogleWorkspaceUser => (
                        client.unsuspend_user(&user).await,
                        "unsuspended",
                        "not suspended",
                    ),
                    _ => (
                        client.sign_out(&user).await,
                        "signed out everywhere",
                        "signed out everywhere",
                    ),
                };
                match res {
                    Ok(GoogleWorkspaceContainmentOutcome::Done) => {
                        ContainmentTargetOutcome::done(done)
                    }
                    Ok(GoogleWorkspaceContainmentOutcome::AlreadyDone) => {
                        ContainmentTargetOutcome::already_done(already)
                    }
                    Err(err) => ContainmentTargetOutcome::failed(err.message()),
                }
            }
        };
        outcomes.insert(value.clone(), outcome);
    }
    Ok(outcomes)
}

async fn act_in_crowdstrike(
    action: ContainmentAction,
    settings: &ConnectorSettings,
    values: &[String],
    transport: Arc<dyn ConnectorTransport>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, ConnectorError> {
    let cloud = {
        let c = setting_text(&settings.config, "cloud");
        if c.is_empty() {
            "us-1".to_owned()
        } else {
            c
        }
    };
    let client = CrowdStrikeResponseClient::new(
        &cloud,
        setting_text(&settings.config, "clientId"),
        setting_text(&settings.secrets, "clientSecret"),
        transport,
    )?;
    let is_lift = action == ContainmentAction::LiftCrowdStrikeContainment;
    let done = if is_lift {
        "containment lifted"
    } else {
        "contained"
    };
    let mut outcomes = HashMap::new();
    for value in values {
        let outcome = match client.find_device_ids(value).await {
            Err(err) => ContainmentTargetOutcome::failed(err.message()),
            Ok(ids) if ids.is_empty() => {
                ContainmentTargetOutcome::not_found("not found in CrowdStrike Falcon")
            }
            Ok(ids) => {
                let res = if is_lift {
                    client.lift_containment(&ids).await
                } else {
                    client.contain_devices(&ids).await
                };
                match res {
                    Ok(()) => {
                        let detail = if ids.len() == 1 {
                            done.to_owned()
                        } else {
                            format!("{done} ({} devices with this hostname)", ids.len())
                        };
                        ContainmentTargetOutcome::done(detail)
                    }
                    Err(err) => ContainmentTargetOutcome::failed(err.message()),
                }
            }
        };
        outcomes.insert(value.clone(), outcome);
    }
    Ok(outcomes)
}

async fn act_in_defender(
    action: ContainmentAction,
    settings: &ConnectorSettings,
    values: &[String],
    isolation_type: DefenderIsolationType,
    case_number: &str,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, ConnectorError> {
    let cloud = {
        let c = setting_text(&settings.config, "cloud");
        if c.is_empty() {
            "public".to_owned()
        } else {
            c
        }
    };
    let client = DefenderResponseClient::new(
        setting_text(&settings.config, "tenantId"),
        setting_text(&settings.config, "clientId"),
        setting_text(&settings.secrets, "clientSecret"),
        &cloud,
        transport,
    )?;
    let is_release = action == ContainmentAction::ReleaseDefenderDevice;
    let mut outcomes = HashMap::new();
    for value in values {
        let outcome = match client.find_machines(value).await {
            Err(err) => ContainmentTargetOutcome::failed(err.message()),
            Ok(machines) if machines.is_empty() => {
                ContainmentTargetOutcome::not_found("not found in Microsoft Defender")
            }
            Ok(machines) => {
                let mut err_msg: Option<String> = None;
                for machine in &machines {
                    let res = if is_release {
                        client
                            .release_machine(
                                &machine.id,
                                &format!("Released by OneUptime for security case {case_number}."),
                            )
                            .await
                    } else {
                        client
                            .isolate_machine(
                                &machine.id,
                                isolation_type,
                                &format!(
                                    "Isolated by a OneUptime playbook for security case {case_number}."
                                ),
                            )
                            .await
                    };
                    if let Err(err) = res {
                        err_msg = Some(err.message().to_owned());
                        break;
                    }
                }
                match err_msg {
                    Some(msg) => ContainmentTargetOutcome::failed(msg),
                    None if is_release => ContainmentTargetOutcome::done("released from isolation"),
                    None => ContainmentTargetOutcome::done(format!(
                        "isolated ({})",
                        isolation_type.lower()
                    )),
                }
            }
        };
        outcomes.insert(value.clone(), outcome);
    }
    Ok(outcomes)
}

async fn act_in_neuvector(
    action: ContainmentAction,
    settings: &ConnectorSettings,
    values: &[String],
    transport: Arc<dyn ConnectorTransport>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, ConnectorError> {
    let client = NeuVectorResponseClient::from_settings(
        settings,
        transport,
        "Add the Controller URL and API key on this NeuVector connection before quarantining containers.",
    )?;
    let is_release = action == ContainmentAction::UnquarantineNeuVectorWorkload;
    let mut outcomes = HashMap::new();
    for value in values {
        let outcome = match client.find_workload(value).await {
            Err(err) => ContainmentTargetOutcome::failed(err.message()),
            Ok(NeuVectorWorkloadLookupResult::NotFound) => {
                ContainmentTargetOutcome::not_found("not found in NeuVector")
            }
            Ok(NeuVectorWorkloadLookupResult::Exited(_)) => {
                ContainmentTargetOutcome::not_found("already exited in NeuVector")
            }
            Ok(NeuVectorWorkloadLookupResult::Ambiguous {
                match_count,
                namespaces,
            }) => {
                let ns_note = if namespaces.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", namespaces.join(", "))
                };
                ContainmentTargetOutcome::failed(format!(
                    "matches {match_count} pods{ns_note}; include the namespace (namespace/pod) to quarantine one"
                ))
            }
            Ok(NeuVectorWorkloadLookupResult::Found(workload)) => {
                let res = if is_release {
                    client.unquarantine_workload(&workload).await
                } else {
                    client.quarantine_workload(&workload).await
                };
                match res {
                    Ok(NeuVectorContainmentOutcome::AlreadyDone) => {
                        ContainmentTargetOutcome::already_done(if is_release {
                            "not quarantined"
                        } else {
                            "already quarantined"
                        })
                    }
                    Ok(NeuVectorContainmentOutcome::Done) => {
                        ContainmentTargetOutcome::done(if is_release {
                            "released from quarantine"
                        } else {
                            "quarantined"
                        })
                    }
                    Err(err) => ContainmentTargetOutcome::failed(err.message()),
                }
            }
        };
        outcomes.insert(value.clone(), outcome);
    }
    client.close().await;
    Ok(outcomes)
}

/// Reads back where an account, host, or workload stands without changing it
/// (`SecurityPlaybookContainment.readState`).
///
/// # Errors
///
/// When the product cannot be read or is unsupported.
pub async fn read_state(
    settings: &ConnectorSettings,
    value: &str,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<ProductContainmentReading, ConnectorError> {
    let provider_label = product_name(settings.provider);
    let trimmed = value.trim();
    let not_found = ProductContainmentReading {
        provider: provider_label,
        containment: ProductContainment::NotFound,
        how: None,
        since: None,
        sessions_ended_at: None,
        url: None,
    };

    match settings.provider {
        Provider::OktaSystemLog => {
            let org_url = setting_text(&settings.config, "orgUrl");
            let client = OktaResponseClient::new(
                &org_url,
                setting_text(&settings.secrets, "apiToken"),
                transport,
            )?;
            let Some((user, changed_at)) = client.read_user_state(trimmed).await? else {
                return Ok(not_found);
            };
            let is_held = user.status.eq_ignore_ascii_case("SUSPENDED")
                || user.status.eq_ignore_ascii_case("DEPROVISIONED");
            Ok(ProductContainmentReading {
                provider: provider_label,
                containment: if is_held {
                    ProductContainment::Contained
                } else {
                    ProductContainment::NotContained
                },
                how: is_held.then_some(ProductContainmentHow::Suspended),
                since: if is_held { changed_at } else { None },
                sessions_ended_at: None,
                url: okta_user_url(&org_url, &user.id),
            })
        }
        Provider::MicrosoftEntraId => {
            let cloud = {
                let c = setting_text(&settings.config, "cloud");
                if c.is_empty() {
                    "public".to_owned()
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
            )?;
            let Some(user) = client.find_user(trimmed).await? else {
                return Ok(not_found);
            };
            let url = entra_id_user_url(&cloud, &user.id);
            if user.account_enabled {
                return Ok(ProductContainmentReading {
                    provider: provider_label,
                    containment: ProductContainment::NotContained,
                    how: None,
                    since: None,
                    sessions_ended_at: None,
                    url,
                });
            }
            let sessions_ended_at = client.read_sessions_valid_from(&user).await?;
            Ok(ProductContainmentReading {
                provider: provider_label,
                containment: ProductContainment::Contained,
                how: Some(ProductContainmentHow::Disabled),
                since: None,
                sessions_ended_at,
                url,
            })
        }
        Provider::GoogleWorkspace => {
            let client = GoogleWorkspaceResponseClient::new(
                setting_text(&settings.secrets, "serviceAccountJson"),
                setting_text(&settings.config, "adminEmail"),
                transport,
            );
            let Some(user) = client.find_user(trimmed).await? else {
                return Ok(not_found);
            };
            Ok(ProductContainmentReading {
                provider: provider_label,
                containment: if user.suspended {
                    ProductContainment::Contained
                } else {
                    ProductContainment::NotContained
                },
                how: user.suspended.then_some(ProductContainmentHow::Suspended),
                since: None,
                sessions_ended_at: None,
                url: Some(format!(
                    "https://admin.google.com/ac/users/{}",
                    encode_uri_component(&user.id)
                )),
            })
        }
        Provider::CrowdStrikeFalcon => {
            let cloud = {
                let c = setting_text(&settings.config, "cloud");
                if c.is_empty() {
                    "us-1".to_owned()
                } else {
                    c
                }
            };
            let client = CrowdStrikeResponseClient::new(
                &cloud,
                setting_text(&settings.config, "clientId"),
                setting_text(&settings.secrets, "clientSecret"),
                transport,
            )?;
            let ids = client.find_device_ids(trimmed).await?;
            if ids.is_empty() {
                return Ok(not_found);
            }
            let statuses = client.get_containment_statuses(&ids).await?;
            let url = falcon_console_url(&cloud).map(|console| {
                format!(
                    "{console}/hosts/hosts/host/{}",
                    encode_uri_component(&ids[0])
                )
            });
            if !statuses.is_empty() && statuses.iter().all(|d| d.status == "contained") {
                return Ok(ProductContainmentReading {
                    provider: provider_label,
                    containment: ProductContainment::Contained,
                    how: Some(ProductContainmentHow::NetworkContained),
                    since: None,
                    sessions_ended_at: None,
                    url,
                });
            }
            let pending = statuses.iter().any(|d| d.status == "containment_pending");
            Ok(ProductContainmentReading {
                provider: provider_label,
                containment: if pending {
                    ProductContainment::Pending
                } else {
                    ProductContainment::NotContained
                },
                how: None,
                since: None,
                sessions_ended_at: None,
                url,
            })
        }
        Provider::MicrosoftDefenderXdr => {
            let cloud = {
                let c = setting_text(&settings.config, "cloud");
                if c.is_empty() {
                    "public".to_owned()
                } else {
                    c
                }
            };
            let client = DefenderResponseClient::new(
                setting_text(&settings.config, "tenantId"),
                setting_text(&settings.config, "clientId"),
                setting_text(&settings.secrets, "clientSecret"),
                &cloud,
                transport,
            )?;
            let machines = client.find_machines(trimmed).await?;
            if machines.is_empty() {
                return Ok(not_found);
            }
            let mut since: Option<DateTime<Utc>> = None;
            let mut all_isolated = true;
            for machine in &machines {
                let isolation = client.get_isolation(&machine.id).await?;
                match isolation {
                    Some(state) if state.is_isolated => {
                        if let Some(ts) = state.since {
                            if since.is_none_or(|prev| ts > prev) {
                                since = Some(ts);
                            }
                        }
                    }
                    _ => {
                        all_isolated = false;
                        break;
                    }
                }
            }
            let portal = portal_host_for_cloud(&cloud);
            Ok(ProductContainmentReading {
                provider: provider_label,
                containment: if all_isolated {
                    ProductContainment::Contained
                } else {
                    ProductContainment::NotContained
                },
                how: all_isolated.then_some(ProductContainmentHow::Isolated),
                since: if all_isolated { since } else { None },
                sessions_ended_at: None,
                url: Some(format!(
                    "{portal}/machines/{}",
                    encode_uri_component(&machines[0].id)
                )),
            })
        }
        Provider::NeuVector => {
            let client = NeuVectorResponseClient::from_settings(
                settings,
                transport,
                "This NeuVector connection has no Controller URL configured.",
            )?;
            let result = client.find_workload(trimmed).await;
            client.close().await;
            let NeuVectorWorkloadLookupResult::Found(workload) = result? else {
                return Ok(not_found);
            };
            let is_quarantined = workload.state == "quarantined";
            Ok(ProductContainmentReading {
                provider: provider_label,
                containment: if is_quarantined {
                    ProductContainment::Contained
                } else {
                    ProductContainment::NotContained
                },
                how: is_quarantined.then_some(ProductContainmentHow::Quarantined),
                since: None,
                sessions_ended_at: None,
                url: None,
            })
        }
        _ => Err(ConnectorError::new(format!(
            "OneUptime cannot read an account or a host in {provider_label}."
        ))),
    }
}

/// Reads back whether an account's password was reset and sessions ended without changing it
/// (`SecurityPlaybookContainment.readAccountCredentials`, `#10347`).
///
/// # Errors
///
/// When the product cannot be read or is unsupported.
pub async fn read_account_credentials(
    settings: &ConnectorSettings,
    value: &str,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Option<AccountFixFacts>, ConnectorError> {
    let provider_label = product_name(settings.provider);
    let trimmed = value.trim();
    match settings.provider {
        Provider::OktaSystemLog => {
            let org_url = setting_text(&settings.config, "orgUrl");
            let client = OktaResponseClient::new(
                &org_url,
                setting_text(&settings.secrets, "apiToken"),
                transport,
            )?;
            let Some((user, password_changed_at)) = client.read_password_changed(trimmed).await?
            else {
                return Ok(None);
            };
            let sessions_ended_at = client.read_sessions_cleared_at(&user, since, now).await?;
            Ok(Some(AccountFixFacts {
                provider: provider_label,
                can_tell_password: true,
                password_changed_at,
                sessions_ended_at,
                has_mfa: None,
                url: okta_user_url(&org_url, &user.id),
            }))
        }
        Provider::MicrosoftEntraId => {
            let cloud = {
                let c = setting_text(&settings.config, "cloud");
                if c.is_empty() {
                    "public".to_owned()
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
            )?;
            let Some(user) = client.find_user(trimmed).await? else {
                return Ok(None);
            };
            let state = client.read_credential_state(&user).await?;
            Ok(Some(AccountFixFacts {
                provider: provider_label,
                can_tell_password: true,
                password_changed_at: state.password_changed_at,
                sessions_ended_at: state.sessions_valid_from,
                has_mfa: None,
                url: entra_id_user_url(&cloud, &user.id),
            }))
        }
        Provider::GoogleWorkspace => {
            let client = GoogleWorkspaceResponseClient::new(
                setting_text(&settings.secrets, "serviceAccountJson"),
                setting_text(&settings.config, "adminEmail"),
                transport,
            );
            let Some(user) = client.find_user(trimmed).await? else {
                return Ok(None);
            };
            Ok(Some(AccountFixFacts {
                provider: provider_label,
                can_tell_password: false,
                password_changed_at: None,
                sessions_ended_at: None,
                has_mfa: None,
                url: Some(format!(
                    "https://admin.google.com/ac/users/{}",
                    encode_uri_component(&user.id)
                )),
            }))
        }
        _ => Err(ConnectorError::new(format!(
            "OneUptime cannot read an account in {provider_label}."
        ))),
    }
}

/// Reads back whether an account has MFA set up without changing it
/// (`SecurityPlaybookContainment.readAccountMfa`, `#10347`).
///
/// # Errors
///
/// When the product cannot be read or is unsupported.
pub async fn read_account_mfa(
    settings: &ConnectorSettings,
    value: &str,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Option<AccountFixFacts>, ConnectorError> {
    let provider_label = product_name(settings.provider);
    let trimmed = value.trim();
    match settings.provider {
        Provider::OktaSystemLog => {
            let org_url = setting_text(&settings.config, "orgUrl");
            let client = OktaResponseClient::new(
                &org_url,
                setting_text(&settings.secrets, "apiToken"),
                transport,
            )?;
            let Some(user) = client.find_user(trimmed).await? else {
                return Ok(None);
            };
            let has_mfa = client.has_active_factor(&user).await?;
            Ok(Some(AccountFixFacts {
                provider: provider_label,
                can_tell_password: false,
                password_changed_at: None,
                sessions_ended_at: None,
                has_mfa: Some(has_mfa),
                url: okta_user_url(&org_url, &user.id),
            }))
        }
        Provider::MicrosoftEntraId => {
            let cloud = {
                let c = setting_text(&settings.config, "cloud");
                if c.is_empty() {
                    "public".to_owned()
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
            )?;
            let Some(user) = client.find_user(trimmed).await? else {
                return Ok(None);
            };
            let methods = client.read_mfa_methods(&user).await?;
            Ok(Some(AccountFixFacts {
                provider: provider_label,
                can_tell_password: false,
                password_changed_at: None,
                sessions_ended_at: None,
                has_mfa: Some(!methods.is_empty()),
                url: entra_id_user_url(&cloud, &user.id),
            }))
        }
        Provider::GoogleWorkspace => {
            let client = GoogleWorkspaceResponseClient::new(
                setting_text(&settings.secrets, "serviceAccountJson"),
                setting_text(&settings.config, "adminEmail"),
                transport,
            );
            let Some(user) = client.find_user(trimmed).await? else {
                return Ok(None);
            };
            Ok(Some(AccountFixFacts {
                provider: provider_label,
                can_tell_password: false,
                password_changed_at: None,
                sessions_ended_at: None,
                has_mfa: Some(user.is_enrolled_in_2sv),
                url: Some(format!(
                    "https://admin.google.com/ac/users/{}",
                    encode_uri_component(&user.id)
                )),
            }))
        }
        _ => Err(ConnectorError::new(format!(
            "OneUptime cannot read an account in {provider_label}."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containment::google_workspace::GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE;
    use crate::transport::{HttpBody, HttpRequest, HttpResponse, TransportError};
    use async_trait::async_trait;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use http::Method;
    use parking_lot::Mutex;
    use serde_json::{json, Map};
    use std::collections::BTreeMap;
    use std::fmt;

    type Handler = Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>;

    struct ScriptedTransport {
        calls: Mutex<Vec<(Method, String, String)>>,
        handler: Handler,
    }

    impl fmt::Debug for ScriptedTransport {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("ScriptedTransport").finish_non_exhaustive()
        }
    }

    impl ScriptedTransport {
        fn new(
            handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                handler: Box::new(handler),
            })
        }

        fn recorded(&self) -> Vec<(Method, String, String)> {
            self.calls.lock().clone()
        }
    }

    #[async_trait]
    impl ConnectorTransport for ScriptedTransport {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            let body = match &request.body {
                None => String::new(),
                Some(HttpBody::Text(s)) => s.clone(),
                Some(HttpBody::Form(pairs)) => pairs
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("&"),
            };
            self.calls
                .lock()
                .push((request.method.clone(), request.url.clone(), body));
            Ok((self.handler)(&request))
        }
    }

    fn ok_json(value: serde_json::Value) -> HttpResponse {
        HttpResponse::new(200, value.to_string(), BTreeMap::new())
    }

    fn status_json(status: u16, value: serde_json::Value) -> HttpResponse {
        HttpResponse::new(status, value.to_string(), BTreeMap::new())
    }

    fn make_settings(
        provider: Provider,
        config: serde_json::Value,
        secrets: serde_json::Value,
    ) -> ConnectorSettings {
        ConnectorSettings {
            provider,
            config: config.as_object().cloned().unwrap_or_else(Map::new),
            secrets: secrets.as_object().cloned().unwrap_or_else(Map::new),
            alerting_only: false,
            blocking: None,
        }
    }

    fn test_google_service_account_json() -> String {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048);
        let Ok(key) = key else {
            return String::new();
        };
        let Ok(der) = key.as_der() else {
            return String::new();
        };
        let b64 = STANDARD.encode(der.as_ref());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n");
        json!({
            "type": "service_account",
            "client_email": "oneuptime@acme.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string()
    }

    #[tokio::test]
    async fn okta_suspend_unsuspend_end_sessions_and_already_done() {
        let transport = ScriptedTransport::new(|req| {
            if req.method == Method::GET && req.url.ends_with("/users/alice%40acme.com") {
                ok_json(
                    json!({ "id": "00u1", "status": "ACTIVE", "profile": { "login": "alice@acme.com" } }),
                )
            } else if req.method == Method::GET && req.url.ends_with("/users/already%40acme.com") {
                ok_json(
                    json!({ "id": "00u2", "status": "SUSPENDED", "profile": { "login": "already@acme.com" } }),
                )
            } else if req.method == Method::GET && req.url.ends_with("/users/ghost%40acme.com") {
                status_json(404, json!({ "errorSummary": "Not found" }))
            } else {
                ok_json(json!({}))
            }
        });
        let settings = make_settings(
            Provider::OktaSystemLog,
            json!({ "orgUrl": "https://acme.okta.com" }),
            json!({ "apiToken": "tok-secret" }),
        );
        let targets = vec![
            "alice@acme.com".to_owned(),
            "already@acme.com".to_owned(),
            "ghost@acme.com".to_owned(),
        ];
        let res = act_on_targets(
            ContainmentAction::SuspendOktaUser,
            "Acme Okta",
            &settings,
            &targets,
            DefenderIsolationType::Full,
            "SEC-1",
            transport.clone(),
        )
        .await;
        assert!(res.is_ok());
        let map = res.unwrap_or_default();
        assert_eq!(map["alice@acme.com"].state, ContainmentOutcomeState::Done);
        assert_eq!(map["alice@acme.com"].detail, "suspended");
        assert_eq!(
            map["already@acme.com"].state,
            ContainmentOutcomeState::AlreadyDone
        );
        assert_eq!(map["already@acme.com"].detail, "already suspended");
        assert_eq!(
            map["ghost@acme.com"].state,
            ContainmentOutcomeState::NotFound
        );

        // Undo (unsuspend) on already-suspended user sends POST .../lifecycle/unsuspend.
        let undone = undo_target(
            ContainmentAction::SuspendOktaUser,
            "Acme Okta",
            &settings,
            "already@acme.com",
            "SEC-1",
            transport.clone(),
        )
        .await;
        assert!(undone.is_ok());
        assert_eq!(
            undone.ok().map(|o| o.state),
            Some(ContainmentOutcomeState::Done)
        );
        assert!(transport
            .recorded()
            .iter()
            .any(|(m, u, _)| *m == Method::POST && u.ends_with("/users/00u2/lifecycle/unsuspend")));
    }

    #[tokio::test]
    async fn crowdstrike_and_defender_contain_and_release_hosts() {
        let cs_transport = ScriptedTransport::new(|req| {
            if req.url.ends_with("/oauth2/token") {
                ok_json(json!({ "access_token": "cs-tok" }))
            } else if req.url.contains("/devices/queries/devices/v1") {
                ok_json(json!({ "resources": ["aid-1", "aid-2"] }))
            } else {
                ok_json(json!({ "resources": [] }))
            }
        });
        let cs_settings = make_settings(
            Provider::CrowdStrikeFalcon,
            json!({ "cloud": "us-1", "clientId": "cid" }),
            json!({ "clientSecret": "csec" }),
        );
        let cs_out = act_on_targets(
            ContainmentAction::ContainCrowdStrikeHost,
            "Falcon",
            &cs_settings,
            &["web-01".to_owned()],
            DefenderIsolationType::Full,
            "SEC-2",
            cs_transport.clone(),
        )
        .await;
        assert!(cs_out.is_ok());
        assert_eq!(
            cs_out.unwrap_or_default()["web-01"].detail,
            "contained (2 devices with this hostname)"
        );

        let def_transport = ScriptedTransport::new(|req| {
            if req.url.contains("/oauth2/v2.0/token") {
                ok_json(json!({ "access_token": "def-tok" }))
            } else if req.url.contains("/api/machines?") {
                ok_json(json!({
                    "value": [
                        { "id": "m-1", "computerDnsName": "web-01.corp.local" },
                        { "id": "m-2", "computerDnsName": "web-010.corp.local" }
                    ]
                }))
            } else {
                ok_json(json!({ "id": "act-1" }))
            }
        });
        let def_settings = make_settings(
            Provider::MicrosoftDefenderXdr,
            json!({ "cloud": "public", "tenantId": "tid", "clientId": "cid" }),
            json!({ "clientSecret": "csec" }),
        );
        let def_out = act_on_targets(
            ContainmentAction::IsolateDefenderDevice,
            "Defender",
            &def_settings,
            &["web-01".to_owned()],
            DefenderIsolationType::Selective,
            "SEC-2",
            def_transport.clone(),
        )
        .await;
        assert!(def_out.is_ok());
        assert_eq!(
            def_out.unwrap_or_default()["web-01"].detail,
            "isolated (selective)"
        );
        // Only m-1 (exact/subdomain match) was isolated, NOT web-010!
        let isolate_calls: Vec<_> = def_transport
            .recorded()
            .into_iter()
            .filter(|(m, u, _)| *m == Method::POST && u.contains("/isolate"))
            .collect();
        assert_eq!(isolate_calls.len(), 1);
        assert!(isolate_calls[0].1.contains("/machines/m-1/isolate"));
        assert!(isolate_calls[0].2.contains("\"Selective\""));
    }

    #[tokio::test]
    async fn entra_id_google_workspace_and_neuvector_act_and_close_sessions() {
        // Entra ID falls back to mail filter when direct lookup 404s.
        let entra_transport = ScriptedTransport::new(|req| {
            if req.url.contains("/oauth2/v2.0/token") {
                ok_json(json!({ "access_token": "ms-tok" }))
            } else if req.url.contains("/v1.0/users/bob%40acme.com?") {
                status_json(404, json!({}))
            } else if req.url.contains("/v1.0/users?") {
                ok_json(json!({
                    "value": [{ "id": "u-bob", "userPrincipalName": "bob_ext@acme.onmicrosoft.com", "accountEnabled": true }]
                }))
            } else {
                status_json(204, json!({}))
            }
        });
        let entra_settings = make_settings(
            Provider::MicrosoftEntraId,
            json!({ "cloud": "public", "tenantId": "t1", "clientId": "c1" }),
            json!({ "clientSecret": "s1" }),
        );
        let entra_res = act_on_targets(
            ContainmentAction::DisableEntraIdUser,
            "Entra",
            &entra_settings,
            &["bob@acme.com".to_owned()],
            DefenderIsolationType::Full,
            "SEC-3",
            entra_transport,
        )
        .await;
        assert!(entra_res.is_ok());
        assert_eq!(
            entra_res.unwrap_or_default()["bob@acme.com"].detail,
            "disabled"
        );

        // Google Workspace mints JWT assertion, looks up user, and suspends.
        let gw_transport = ScriptedTransport::new(|req| {
            if req.url.contains("oauth2.googleapis.com/token") {
                ok_json(json!({ "access_token": "gw-tok" }))
            } else if req.method == Method::GET {
                ok_json(
                    json!({ "id": "g-1", "primaryEmail": "carol@acme.com", "suspended": false }),
                )
            } else {
                ok_json(json!({ "id": "g-1", "suspended": true }))
            }
        });
        let gw_settings = make_settings(
            Provider::GoogleWorkspace,
            json!({ "adminEmail": "admin@acme.com" }),
            json!({ "serviceAccountJson": test_google_service_account_json() }),
        );
        let gw_res = act_on_targets(
            ContainmentAction::SuspendGoogleWorkspaceUser,
            "Workspace",
            &gw_settings,
            &["carol@acme.com".to_owned()],
            DefenderIsolationType::Full,
            "SEC-4",
            gw_transport,
        )
        .await;
        assert!(gw_res.is_ok());
        assert_eq!(
            gw_res.unwrap_or_default()["carol@acme.com"].detail,
            "suspended"
        );

        // NeuVector signs in with username/password, resolves child container -> parent pod, quarantines, and logs out!
        let nv_transport = ScriptedTransport::new(|req| {
            if req.method == Method::POST && req.url.ends_with("/v1/auth") {
                ok_json(json!({ "token": { "token": "nv-sess" } }))
            } else if req.method == Method::GET && req.url.ends_with("/v1/workload/abcdef123456") {
                ok_json(json!({
                    "workload": {
                        "id": "abcdef123456",
                        "name": "app",
                        "state": "running",
                        "share_ns_with": "pod-parent-001",
                        "cap_quarantine": true
                    }
                }))
            } else if req.method == Method::GET && req.url.ends_with("/v1/workload/pod-parent-001")
            {
                ok_json(json!({
                    "workload": {
                        "id": "pod-parent-001",
                        "pod_name": "api-pod-1",
                        "domain": "prod",
                        "state": "running",
                        "cap_quarantine": true
                    }
                }))
            } else {
                ok_json(json!({}))
            }
        });
        let nv_settings = make_settings(
            Provider::NeuVector,
            json!({ "controllerUrl": "https://nv.local:10443", "username": "secops" }),
            json!({ "password": "secret-password" }),
        );
        let nv_res = act_on_targets(
            ContainmentAction::QuarantineNeuVectorWorkload,
            "NeuVector",
            &nv_settings,
            &["abcdef123456".to_owned()],
            DefenderIsolationType::Full,
            "SEC-5",
            nv_transport.clone(),
        )
        .await;
        assert!(nv_res.is_ok());
        assert_eq!(
            nv_res.unwrap_or_default()["abcdef123456"].detail,
            "quarantined"
        );
        let calls = nv_transport.recorded();
        assert!(calls.iter().any(|(m, u, b)| *m == Method::PATCH
            && u.ends_with("/v1/workload/pod-parent-001")
            && b.contains("\"quarantine\":true")));
        assert!(calls
            .iter()
            .any(|(m, u, _)| *m == Method::DELETE && u.ends_with("/v1/auth")));
    }

    #[tokio::test]
    async fn read_account_credentials_and_mfa_cover_okta_entra_and_google(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let since = DateTime::parse_from_rfc3339("2026-04-10T10:00:00Z")?.with_timezone(&Utc);
        let now = DateTime::parse_from_rfc3339("2026-04-10T12:00:00Z")?.with_timezone(&Utc);

        // Okta: passwordChanged + user.session.clear log + active MFA factor
        let okta_transport = ScriptedTransport::new(|req| {
            if req.url.contains("/api/v1/users/alice%40acme.com") {
                ok_json(json!({
                    "id": "00u123",
                    "status": "ACTIVE",
                    "passwordChanged": "2026-04-10T11:15:00Z",
                    "profile": { "login": "alice@acme.com" }
                }))
            } else if req.url.contains("/api/v1/logs?") {
                ok_json(json!([
                    { "published": "2026-04-10T11:16:00Z" }
                ]))
            } else if req.url.contains("/api/v1/users/00u123/factors") {
                ok_json(json!([
                    { "id": "fct1", "status": "ACTIVE", "factorType": "token:software:totp" }
                ]))
            } else {
                status_json(404, json!({}))
            }
        });
        let okta_settings = make_settings(
            Provider::OktaSystemLog,
            json!({ "orgUrl": "https://acme.okta.com" }),
            json!({ "apiToken": "okta-tok" }),
        );
        let okta_creds = read_account_credentials(
            &okta_settings,
            "alice@acme.com",
            since,
            now,
            okta_transport.clone(),
        )
        .await?
        .ok_or("expected Okta credentials")?;
        assert!(okta_creds.can_tell_password);
        assert_eq!(
            okta_creds.password_changed_at,
            Some(DateTime::parse_from_rfc3339("2026-04-10T11:15:00Z")?.with_timezone(&Utc))
        );
        assert_eq!(
            okta_creds.sessions_ended_at,
            Some(DateTime::parse_from_rfc3339("2026-04-10T11:16:00Z")?.with_timezone(&Utc))
        );
        assert_eq!(
            okta_creds.url.as_deref(),
            Some("https://acme-admin.okta.com/admin/user/profile/view/00u123")
        );

        let okta_mfa = read_account_mfa(&okta_settings, "alice@acme.com", okta_transport)
            .await?
            .ok_or("expected Okta MFA")?;
        assert_eq!(okta_mfa.has_mfa, Some(true));

        // Entra ID: password + sessions valid from + MFA methods + directory readback helpers
        let entra_transport = ScriptedTransport::new(|req| {
            if req.url.contains("/oauth2/v2.0/token") {
                ok_json(json!({ "access_token": "entra-tok" }))
            } else if req.url.contains("lastPasswordChangeDateTime") {
                ok_json(json!({
                    "lastPasswordChangeDateTime": "2026-04-10T11:20:00Z",
                    "signInSessionsValidFromDateTime": "2026-04-10T11:21:00Z"
                }))
            } else if req.url.contains("/authentication/methods") {
                ok_json(json!({
                    "value": [
                        { "id": "pw1", "@odata.type": "#microsoft.graph.passwordAuthenticationMethod" },
                        { "id": "mfa1", "@odata.type": "#microsoft.graph.microsoftAuthenticatorAuthenticationMethod" }
                    ]
                }))
            } else if req.url.contains("/memberOf/microsoft.graph.directoryRole") {
                ok_json(json!({
                    "value": [{ "id": "role-1", "roleTemplateId": "tpl-1", "displayName": "Global Administrator" }]
                }))
            } else if req.url.contains("/memberOf/microsoft.graph.group") {
                ok_json(json!({
                    "value": [{ "id": "grp-1", "displayName": "SecOps" }]
                }))
            } else if req.url.contains("/appRoleAssignments") {
                ok_json(json!({
                    "value": [{ "id": "ara-1", "resourceId": "sp-1", "resourceDisplayName": "Graph" }]
                }))
            } else if req.url.contains("/applications/app-1?") {
                ok_json(json!({
                    "id": "app-1",
                    "passwordCredentials": [{ "keyId": "KEY-PASS-1" }],
                    "keyCredentials": [{ "keyId": "KEY-CERT-2" }]
                }))
            } else if req.url.contains("/servicePrincipals/missing-sp?") {
                status_json(404, json!({}))
            } else if req.url.contains("/v1.0/users/bob%40acme.com?") {
                ok_json(json!({
                    "id": "u-bob",
                    "userPrincipalName": "bob@acme.com",
                    "accountEnabled": true
                }))
            } else {
                status_json(404, json!({}))
            }
        });
        let entra_settings = make_settings(
            Provider::MicrosoftEntraId,
            json!({ "cloud": "public", "tenantId": "t1", "clientId": "c1" }),
            json!({ "clientSecret": "s1" }),
        );
        let entra_creds = read_account_credentials(
            &entra_settings,
            "bob@acme.com",
            since,
            now,
            entra_transport.clone(),
        )
        .await?
        .ok_or("expected Entra creds")?;
        assert!(entra_creds.can_tell_password);
        assert_eq!(
            entra_creds.password_changed_at,
            Some(DateTime::parse_from_rfc3339("2026-04-10T11:20:00Z")?.with_timezone(&Utc))
        );
        assert_eq!(
            entra_creds.sessions_ended_at,
            Some(DateTime::parse_from_rfc3339("2026-04-10T11:21:00Z")?.with_timezone(&Utc))
        );

        let entra_mfa = read_account_mfa(&entra_settings, "bob@acme.com", entra_transport.clone())
            .await?
            .ok_or("expected Entra MFA")?;
        assert_eq!(entra_mfa.has_mfa, Some(true));

        let entra_client = EntraIdResponseClient::new(
            "t1".to_owned(),
            "c1".to_owned(),
            "s1".to_owned(),
            "public",
            entra_transport,
        )?;
        let bob = entra_client
            .find_user("bob@acme.com")
            .await?
            .ok_or("expected bob")?;
        let roles = entra_client.list_directory_roles(&bob).await?;
        assert_eq!(roles.len(), 1);
        assert_eq!(roles[0].name, "Global Administrator");
        let groups = entra_client.list_groups(&bob).await?;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, "grp-1");
        let assignments = entra_client.list_app_role_assignments(&bob).await?;
        assert_eq!(assignments.len(), 1);
        assert_eq!(assignments[0].name, "Graph");
        let key_ids = entra_client
            .read_app_key_ids("Application", "app-1")
            .await?
            .ok_or("expected key ids")?;
        assert_eq!(
            key_ids,
            vec!["key-pass-1".to_owned(), "key-cert-2".to_owned()]
        );
        assert_eq!(
            entra_client
                .read_app_key_ids("ServicePrincipal", "missing-sp")
                .await?,
            None
        );

        // Google Workspace: credentials (can_tell_password=false), MFA (isEnrolledIn2Sv),
        // has_token, and is_group_member (200 / 404 / 403 / unauthorized_client)
        let gw_transport = ScriptedTransport::new(|req| {
            if req.url.contains("oauth2.googleapis.com/token") {
                ok_json(json!({ "access_token": "gw-tok" }))
            } else if req.url.contains("/tokens/client-present") {
                ok_json(json!({ "clientId": "client-present" }))
            } else if req.url.contains("/tokens/client-gone") {
                status_json(404, json!({}))
            } else if req
                .url
                .contains("/groups/admins%40acme.com/members/carol%40acme.com")
            {
                ok_json(json!({ "email": "carol@acme.com" }))
            } else if req
                .url
                .contains("/groups/removed%40acme.com/members/carol%40acme.com")
            {
                status_json(404, json!({}))
            } else if req
                .url
                .contains("/groups/forbidden%40acme.com/members/carol%40acme.com")
            {
                status_json(403, json!({ "error": { "message": "Forbidden" } }))
            } else if req.url.contains("/users/carol%40acme.com") {
                ok_json(json!({
                    "id": "g-carol",
                    "primaryEmail": "carol@acme.com",
                    "suspended": false,
                    "isEnrolledIn2Sv": true
                }))
            } else {
                status_json(404, json!({}))
            }
        });
        let sa_json = test_google_service_account_json();
        let gw_settings = make_settings(
            Provider::GoogleWorkspace,
            json!({ "adminEmail": "admin@acme.com" }),
            json!({ "serviceAccountJson": sa_json }),
        );
        let gw_creds = read_account_credentials(
            &gw_settings,
            "carol@acme.com",
            since,
            now,
            gw_transport.clone(),
        )
        .await?
        .ok_or("expected Google creds")?;
        assert!(!gw_creds.can_tell_password);
        let gw_mfa = read_account_mfa(&gw_settings, "carol@acme.com", gw_transport.clone())
            .await?
            .ok_or("expected Google MFA")?;
        assert_eq!(gw_mfa.has_mfa, Some(true));

        let gw_client = GoogleWorkspaceResponseClient::new(
            sa_json.clone(),
            "admin@acme.com".to_owned(),
            gw_transport,
        );
        let carol = gw_client
            .find_user("carol@acme.com")
            .await?
            .ok_or("expected carol")?;
        assert!(gw_client.has_token(&carol, "client-present").await?);
        assert!(!gw_client.has_token(&carol, "client-gone").await?);
        assert!(
            gw_client
                .is_group_member("admins@acme.com", "carol@acme.com")
                .await?
        );
        assert!(
            !gw_client
                .is_group_member("removed@acme.com", "carol@acme.com")
                .await?
        );
        let err_403 = gw_client
            .is_group_member("forbidden@acme.com", "carol@acme.com")
            .await;
        let Err(err_403) = err_403 else {
            return Err("expected 403 error".into());
        };
        assert_eq!(
            err_403.code(),
            Some(GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE)
        );

        // Delegation missing group scope -> unauthorized_client maps to ACCESS_NOT_GRANTED
        let gw_unauth = ScriptedTransport::new(|_req| {
            status_json(
                401,
                json!({ "error": "unauthorized_client", "error_description": "Client is unauthorized" }),
            )
        });
        let gw_client_unauth =
            GoogleWorkspaceResponseClient::new(sa_json, "admin@acme.com".to_owned(), gw_unauth);
        let err_unauth = gw_client_unauth
            .is_group_member("admins@acme.com", "carol@acme.com")
            .await;
        let Err(err_unauth) = err_unauth else {
            return Err("expected unauthorized_client error".into());
        };
        assert_eq!(
            err_unauth.code(),
            Some(GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE)
        );
        Ok(())
    }
}
