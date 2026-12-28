//! What a failed test of a device management connection says (`getTestFailureWords`): what went
//! wrong, in the words of the service, and what to do about it. The dashboard has words of its
//! own for each kind of failure; these are for who tests a connection through the API.

use crate::cloud_savings::cloud::FailureKind;
use crate::device_management::api::{
    Failure, Stop, INTUNE_READ_PERMISSION, SOTI_READ_PERMISSIONS, WORKSPACE_ONE_READ_PERMISSIONS,
};
use crate::device_management::device::Provider;
use crate::device_management::esper::NO_ENTERPRISE;
use crate::device_management::settings::{Credentials, Settings};

/// A tested connection, as its words name it.
#[derive(Debug, Clone)]
pub(super) struct Tested {
    pub(super) provider: Provider,
    /// The tenant, or the server.
    pub(super) tenant: String,
    /// Whether it signs in as an OAuth client, not as an administrator (Workspace ONE).
    pub(super) is_oauth: bool,
}

/// What a person reads of a test that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FailedTest {
    pub(super) kind: FailureKind,
    pub(super) message: String,
    pub(super) remediation: String,
}

impl Tested {
    /// `tenant` is what the person knows it by.
    pub(super) fn new(settings: &Settings, tenant: String) -> Self {
        Self {
            provider: settings.provider,
            tenant,
            is_oauth: matches!(settings.credentials, Credentials::WorkspaceOneOAuth { .. }),
        }
    }

    /// The words for the kind of failure, and what the service itself said.
    pub(super) fn failed(&self, stop: Stop) -> FailedTest {
        let failure = match stop {
            Stop::Failed(failure) => failure,
            // The words for it say all there is to say.
            Stop::BudgetSpent => Failure::new(FailureKind::RateLimited, ""),
        };
        if failure.message == NO_ENTERPRISE {
            return FailedTest {
                kind: failure.kind,
                message: failure.message,
                remediation: "Make the key as a user of the tenant's enterprise, in API Key Management in the Esper console.".to_string(),
            };
        }
        let (words, remediation) = match self.provider {
            Provider::Esper => self.esper(failure.kind),
            Provider::Intune => self.intune(failure.kind),
            Provider::WorkspaceOne => self.workspace_one(failure.kind),
            Provider::Soti => self.soti(failure.kind),
        };
        FailedTest {
            kind: failure.kind,
            message: format!("{words} {}", failure.message).trim().to_string(),
            remediation,
        }
    }

    fn esper(&self, kind: FailureKind) -> (String, String) {
        let tenant = &self.tenant;
        let host = format!("{tenant}-api.esper.cloud");
        let (words, remediation) = match kind {
            FailureKind::Authentication => (
                format!("Esper refused the API key for the tenant {tenant}."),
                "Copy the key again from API Key Management in the Esper console, or make a new one. A key stops working once it is replaced, or once its user is deleted.",
            ),
            FailureKind::Permission => (
                format!("The API key's user may not read devices in the Esper tenant {tenant}."),
                "Use a key of a user whose Esper role can read devices, groups and apps.",
            ),
            FailureKind::Settings => (
                format!("There is no Esper API at {host}."),
                "Check the tenant: it is the name before .esper.cloud in your Esper console's address.",
            ),
            FailureKind::RateLimited => (
                "Esper asked OneUptime to slow down.".to_string(),
                "Try again in a minute.",
            ),
            FailureKind::Unavailable | FailureKind::Other => (
                format!("OneUptime could not reach the Esper API at {host}."),
                "Check the tenant: it is the name before .esper.cloud in your Esper console's address. If it is right, Esper may be down: try again in a few minutes.",
            ),
        };
        (words, remediation.to_string())
    }

    fn intune(&self, kind: FailureKind) -> (String, String) {
        let tenant = &self.tenant;
        let (words, remediation) = match kind {
            FailureKind::Authentication => (
                format!("Microsoft Entra refused the app registration's client secret for the tenant {tenant}."),
                "Copy the secret's Value again from Certificates & secrets on the app registration, or make a new one: a secret stops working when it expires.",
            ),
            FailureKind::Permission => {
                return (
                    format!("The app registration may not read Intune's devices in the tenant {tenant}."),
                    format!("Give it the application permission {INTUNE_READ_PERMISSION} on Microsoft Graph, under API permissions, and grant admin consent."),
                );
            }
            FailureKind::Settings => (
                format!("Microsoft did not find this tenant or app registration: {tenant}."),
                "Check the tenant ID, the Application (client) ID and the cloud: all three are on the app registration's Overview in the Microsoft Entra admin center.",
            ),
            FailureKind::RateLimited => (
                "Microsoft Graph asked OneUptime to slow down.".to_string(),
                "Try again in a minute.",
            ),
            FailureKind::Unavailable | FailureKind::Other => (
                "OneUptime could not reach Microsoft Graph.".to_string(),
                "Check the cloud the tenant is in. If it is right, Microsoft may be having trouble: try again in a few minutes.",
            ),
        };
        (words, remediation.to_string())
    }

    fn workspace_one(&self, kind: FailureKind) -> (String, String) {
        let server = &self.tenant;
        let (words, remediation) = match kind {
            FailureKind::Authentication if self.is_oauth => (
                "Workspace ONE refused the OAuth client's ID or secret.".to_string(),
                "Copy the Client ID and Client Secret again from Groups & Settings > Configurations > OAuth Client Management, and check the region: it is where the tenant's data center is.",
            ),
            FailureKind::Authentication => (
                "Workspace ONE refused the administrator's username, password or REST API key."
                    .to_string(),
                "Check the username and password, and copy the REST API key again from Groups & Settings > All Settings > System > Advanced > API > REST API.",
            ),
            FailureKind::Permission => {
                let who = if self.is_oauth {
                    "OAuth client"
                } else {
                    "administrator"
                };
                return (
                    format!("Workspace ONE does not let OneUptime read the devices at {server}."),
                    format!("Give OneUptime's admin role the permissions {WORKSPACE_ONE_READ_PERMISSIONS}, and make the {who} at the organization group whose devices it reads."),
                );
            }
            FailureKind::Settings => (
                format!("OneUptime could not read Workspace ONE at {server}."),
                "Check the REST API URL: Groups & Settings > All Settings > System > Advanced > API > REST API shows it. OneUptime Cloud reads servers on the public internet only.",
            ),
            FailureKind::RateLimited => (
                "Workspace ONE asked OneUptime to slow down.".to_string(),
                "Try again in a minute. If the tenant's daily API quota is used up, its usage under Groups & Settings > All Settings > System > Advanced > API > REST API says so.",
            ),
            FailureKind::Unavailable | FailureKind::Other => (
                format!("OneUptime could not reach Workspace ONE at {server}."),
                "Check the REST API URL. If it is right, the server may be having trouble: try again in a few minutes.",
            ),
        };
        (words, remediation.to_string())
    }

    fn soti(&self, kind: FailureKind) -> (String, String) {
        let server = &self.tenant;
        let (words, remediation) = match kind {
            FailureKind::Authentication => (
                format!("MobiControl at {server} refused OneUptime's sign-in."),
                "Check the API client's ID and secret, from Global Settings > Services > API Client, and the user's username and password. The user must be a MobiControl user with Web Console Access.",
            ),
            FailureKind::Permission => {
                return (
                    format!("The MobiControl user may not read the devices at {server}."),
                    format!("Give it the permissions {SOTI_READ_PERMISSIONS}."),
                );
            }
            FailureKind::Settings => (
                format!("OneUptime could not read MobiControl at {server}."),
                "Check the server's address: it is the address of the web console, without /MobiControl. OneUptime Cloud reads servers on the public internet only.",
            ),
            FailureKind::RateLimited => (
                "MobiControl asked OneUptime to slow down.".to_string(),
                "Try again in a minute.",
            ),
            FailureKind::Unavailable | FailureKind::Other => (
                format!("OneUptime could not reach MobiControl at {server}."),
                "Check the server's address. If it is right, the server may be having trouble: try again in a few minutes.",
            ),
        };
        (words, remediation.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAID: &str = "The service said so.";

    /// What a refusal of each kind says, before the service's own words, and what to do.
    fn words_of(tested: &Tested) -> Vec<(String, String)> {
        [
            FailureKind::Authentication,
            FailureKind::Permission,
            FailureKind::Settings,
            FailureKind::RateLimited,
            FailureKind::Unavailable,
            FailureKind::Other,
        ]
        .into_iter()
        .map(|kind| {
            let failed = tested.failed(Failure::new(kind, SAID).into());
            assert_eq!(failed.kind, kind);
            let words = failed
                .message
                .strip_suffix(SAID)
                .map(|words| words.trim_end().to_string());
            (words.unwrap_or_default(), failed.remediation)
        })
        .collect()
    }

    fn tested(provider: Provider, tenant: &str, is_oauth: bool) -> Tested {
        Tested {
            provider,
            tenant: tenant.to_string(),
            is_oauth,
        }
    }

    /// Each kind of failure in its order: the words, and a part of what to do.
    #[track_caller]
    fn assert_words(tested: &Tested, expected: [(&str, &str); 6]) {
        for ((words, remediation), (expected, part)) in words_of(tested).iter().zip(expected) {
            assert_eq!(words, expected);
            assert!(remediation.contains(part), "{remediation}");
        }
    }

    #[test]
    fn esper_says_what_it_refused_and_what_to_do() {
        let unreachable = "OneUptime could not reach the Esper API at acme-api.esper.cloud.";
        assert_words(
            &tested(Provider::Esper, "acme", false),
            [
                (
                    "Esper refused the API key for the tenant acme.",
                    "Copy the key again from API Key Management in the Esper console",
                ),
                (
                    "The API key's user may not read devices in the Esper tenant acme.",
                    "whose Esper role can read devices, groups and apps",
                ),
                (
                    "There is no Esper API at acme-api.esper.cloud.",
                    "the name before .esper.cloud",
                ),
                (
                    "Esper asked OneUptime to slow down.",
                    "Try again in a minute.",
                ),
                (unreachable, "Esper may be down"),
                (unreachable, "Esper may be down"),
            ],
        );
    }

    #[test]
    fn a_key_whose_user_is_in_no_enterprise_is_told_so() {
        let failed = tested(Provider::Esper, "acme", false)
            .failed(Failure::new(FailureKind::Other, NO_ENTERPRISE).into());
        assert_eq!(failed.message, NO_ENTERPRISE);
        assert_eq!(
            failed.remediation,
            "Make the key as a user of the tenant's enterprise, in API Key Management in the Esper console."
        );
    }

    #[test]
    fn intune_says_what_it_refused_and_what_to_do() {
        let unreachable = "OneUptime could not reach Microsoft Graph.";
        assert_words(
            &tested(Provider::Intune, "contoso.onmicrosoft.com", false),
            [
                (
                    "Microsoft Entra refused the app registration's client secret for the tenant contoso.onmicrosoft.com.",
                    "Copy the secret's Value again from Certificates & secrets",
                ),
                (
                    "The app registration may not read Intune's devices in the tenant contoso.onmicrosoft.com.",
                    "Give it the application permission DeviceManagementManagedDevices.Read.All on Microsoft Graph, under API permissions, and grant admin consent.",
                ),
                (
                    "Microsoft did not find this tenant or app registration: contoso.onmicrosoft.com.",
                    "Check the tenant ID, the Application (client) ID and the cloud",
                ),
                (
                    "Microsoft Graph asked OneUptime to slow down.",
                    "Try again in a minute.",
                ),
                (unreachable, "Check the cloud the tenant is in."),
                (unreachable, "Check the cloud the tenant is in."),
            ],
        );
    }

    #[test]
    fn workspace_one_says_what_it_refused_and_what_to_do() {
        let server = "as1234.awmdm.com";
        let unreachable = "OneUptime could not reach Workspace ONE at as1234.awmdm.com.";
        let others = [
            (
                "OneUptime could not read Workspace ONE at as1234.awmdm.com.",
                "Check the REST API URL: Groups & Settings",
            ),
            (
                "Workspace ONE asked OneUptime to slow down.",
                "If the tenant's daily API quota is used up",
            ),
            (unreachable, "Check the REST API URL. If it is right"),
            (unreachable, "Check the REST API URL. If it is right"),
        ];
        let may_not_read =
            "Workspace ONE does not let OneUptime read the devices at as1234.awmdm.com.";
        assert_words(
            &tested(Provider::WorkspaceOne, server, true),
            [
                (
                    "Workspace ONE refused the OAuth client's ID or secret.",
                    "OAuth Client Management, and check the region",
                ),
                (
                    may_not_read,
                    "API > REST: Devices and Apps, Read, and make the OAuth client at the organization group",
                ),
                others[0],
                others[1],
                others[2],
                others[3],
            ],
        );
        assert_words(
            &tested(Provider::WorkspaceOne, server, false),
            [
                (
                    "Workspace ONE refused the administrator's username, password or REST API key.",
                    "copy the REST API key again",
                ),
                (
                    may_not_read,
                    "API > REST: Devices and Apps, Read, and make the administrator at the organization group",
                ),
                others[0],
                others[1],
                others[2],
                others[3],
            ],
        );
    }

    #[test]
    fn mobicontrol_says_what_it_refused_and_what_to_do() {
        let unreachable = "OneUptime could not reach MobiControl at acme.example.com.";
        assert_words(
            &tested(Provider::Soti, "acme.example.com", false),
            [
                (
                    "MobiControl at acme.example.com refused OneUptime's sign-in.",
                    "Check the API client's ID and secret",
                ),
                (
                    "The MobiControl user may not read the devices at acme.example.com.",
                    "Give it the permissions Web Console Access and View Installed Applications, and View Groups on the device groups to read.",
                ),
                (
                    "OneUptime could not read MobiControl at acme.example.com.",
                    "without /MobiControl",
                ),
                (
                    "MobiControl asked OneUptime to slow down.",
                    "Try again in a minute.",
                ),
                (unreachable, "Check the server's address. If it is right"),
                (unreachable, "Check the server's address. If it is right"),
            ],
        );
    }

    #[test]
    fn a_test_that_ran_out_of_requests_says_so_once() {
        let failed = tested(Provider::Soti, "acme.example.com", false).failed(Stop::BudgetSpent);
        assert_eq!(failed.kind, FailureKind::RateLimited);
        assert_eq!(failed.message, "MobiControl asked OneUptime to slow down.");
    }
}
