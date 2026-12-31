//! Which port the Proxmox VE API answers on and how its certificate is checked, as the settings
//! say it: one reading for the collector, the AI agent's commands and the guests' task log.

use super::DEFAULT_PVE_PORT;
use ou_config::EnvSource;

pub(crate) const PVE_PORT_ENV: &str = "PVE_PORT";
pub(crate) const PVE_VERIFY_SSL_ENV: &str = "PVE_VERIFY_SSL";
pub(crate) const PVE_CA_FILE_ENV: &str = "PVE_CA_FILE";

/// What turns the check of the API's certificate off. Anything else that is set turns it on: a
/// typing error never turns it off.
const VERIFY_OFF_VALUES: [&str; 4] = ["false", "0", "no", "off"];

/// A port as an address or a setting names it, from 1 to 65535.
pub(crate) fn parse_port(text: &str) -> Option<u16> {
    let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let port = is_number.then(|| text.parse::<u16>().ok()).flatten()?;
    (port > 0).then_some(port)
}

/// `PVE_PORT`, when it is set: the port of an address that names none.
pub(crate) fn port_setting(env: &EnvSource) -> Result<Option<u16>, String> {
    let Some(setting) = env.get_non_empty(PVE_PORT_ENV) else {
        return Ok(None);
    };
    parse_port(&setting).map(Some).ok_or_else(|| {
        format!("{PVE_PORT_ENV}=\"{setting}\" is not a port (1-65535). Leave it unset for the Proxmox VE default, {DEFAULT_PVE_PORT}.")
    })
}

/// How the API's certificate is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CertificateCheck {
    /// Whether it is checked at all.
    pub(crate) is_on: bool,
    /// The certificates it is checked against, when the cluster has an authority of its own.
    pub(crate) ca_file: Option<String>,
}

impl CertificateCheck {
    pub(crate) fn from_env(env: &EnvSource) -> Self {
        let ca_file = env.get_non_empty(PVE_CA_FILE_ENV);
        let verify = env.get_non_empty(PVE_VERIFY_SSL_ENV).unwrap_or_default();
        let verify = verify.to_lowercase();
        // Verify TLS by default (including when PVE_VERIFY_SSL is unset/empty or a CA file is
        // provided). Only explicit opt-out values (`false`, `0`, `no`, `off`) disable verification
        // when no CA file is configured.
        let is_on = ca_file.is_some() || !VERIFY_OFF_VALUES.contains(&verify.as_str());
        Self { is_on, ca_file }
    }
}
