//! What this OneUptime server has no port of yet, refused rather than made
//! up.
//!
//! Node checks a custom domain's DNS records and orders its certificates,
//! converts a query with AI, refreshes a monitor's current status from its
//! timeline, tests and reads network controllers and cloud accounts, tests
//! a resource's AI access through its agent, and lists the GitHub app's
//! installations a person may connect. A
//! server mounts the core domain's routes with [`NotServed`] in their place
//! ([`crate::CoreDomainState::with_refusing_providers`]): each route refuses
//! first what Node's refuses first, and then answers, in Node's error shape
//! (a 400 with its message), that this server does not serve it yet.

use crate::state::{
    AiQueryConverter, CloudConnectionClient, ControllerProber, DnsChecker, DnsVerificationOutcome,
    DomainVerifier, GitHubClient, ProbeNotifier, SslOrderer,
};
use crate::DomainError;
use async_trait::async_trait;
use serde_json::Value;

/// What checking a custom domain's CNAME record answers.
pub const CNAME_CHECK_NOT_SERVED_MESSAGE: &str =
    "Checking a custom domain's CNAME record is not served by this OneUptime server yet.";

/// What checking a domain's TXT record answers.
pub const TXT_CHECK_NOT_SERVED_MESSAGE: &str =
    "Checking a domain's TXT record is not served by this OneUptime server yet.";

/// What checking a custom domain's DNS records answers.
pub const DNS_CHECK_NOT_SERVED_MESSAGE: &str =
    "Checking a custom domain's DNS records is not served by this OneUptime server yet.";

/// What ordering a custom domain's SSL certificate answers.
pub const CERTIFICATE_ORDER_NOT_SERVED_MESSAGE: &str =
    "Ordering an SSL certificate is not served by this OneUptime server yet.";

/// What reissuing a custom domain's SSL certificate answers.
pub const CERTIFICATE_REISSUE_NOT_SERVED_MESSAGE: &str =
    "Reissuing an SSL certificate is not served by this OneUptime server yet.";

/// What converting a monitor's query with AI answers.
pub const AI_QUERY_CONVERSION_NOT_SERVED_MESSAGE: &str =
    "Converting a query with AI is not served by this OneUptime server yet.";

/// What refreshing a monitor's current status from its timeline answers.
pub const MONITOR_REFRESH_NOT_SERVED_MESSAGE: &str =
    "Refreshing a monitor's current status is not served by this OneUptime server yet.";

/// What testing a network controller connection answers.
pub const CONTROLLER_TEST_NOT_SERVED_MESSAGE: &str =
    "Testing a network controller connection is not served by this OneUptime server yet.";

/// What reading a network controller connection now answers.
pub const CONTROLLER_READ_NOT_SERVED_MESSAGE: &str =
    "Reading a network controller connection now is not served by this OneUptime server yet.";

/// What testing a cloud connection answers.
pub const CLOUD_TEST_NOT_SERVED_MESSAGE: &str =
    "Testing a cloud connection is not served by this OneUptime server yet.";

/// What reading a cloud connection now answers.
pub const CLOUD_READ_NOT_SERVED_MESSAGE: &str =
    "Reading a cloud connection now is not served by this OneUptime server yet.";

/// What testing a resource's AI access through its agent answers.
pub const AI_ACCESS_TEST_NOT_SERVED_MESSAGE: &str =
    "Testing a resource's AI access is not served by this OneUptime server yet.";

/// What listing the GitHub app's installations answers.
pub const GITHUB_INSTALLATIONS_NOT_SERVED_MESSAGE: &str =
    "Listing GitHub installations is not served by this OneUptime server yet.";

/// The outside services a server has no port of yet: each refuses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotServed;

/// `message`, in Node's error shape.
fn refused<T>(message: &str) -> Result<T, DomainError> {
    Err(DomainError::BadData(message.to_string()))
}

#[async_trait]
impl DomainVerifier for NotServed {
    async fn verify_cname(
        &self,
        _full_domain: &str,
        _expected_cname: &str,
    ) -> Result<DnsVerificationOutcome, DomainError> {
        refused(CNAME_CHECK_NOT_SERVED_MESSAGE)
    }

    async fn verify_txt(
        &self,
        _domain: &str,
        _token: &str,
    ) -> Result<DnsVerificationOutcome, DomainError> {
        refused(TXT_CHECK_NOT_SERVED_MESSAGE)
    }
}

#[async_trait]
impl DnsChecker for NotServed {
    async fn check_dns(
        &self,
        _full_domain: &str,
        _expected_cname: &str,
    ) -> Result<Value, DomainError> {
        refused(DNS_CHECK_NOT_SERVED_MESSAGE)
    }
}

#[async_trait]
impl SslOrderer for NotServed {
    async fn order_certificate(
        &self,
        _domain_id: &str,
        _full_domain: &str,
        _on_demand: bool,
    ) -> Result<Value, DomainError> {
        refused(CERTIFICATE_ORDER_NOT_SERVED_MESSAGE)
    }

    async fn reissue_certificate(
        &self,
        _domain_id: &str,
        _full_domain: &str,
    ) -> Result<Value, DomainError> {
        refused(CERTIFICATE_REISSUE_NOT_SERVED_MESSAGE)
    }
}

#[async_trait]
impl AiQueryConverter for NotServed {
    async fn convert_query(
        &self,
        _project_id: &str,
        _user_id: Option<&str>,
        _body: &Value,
        _is_for_monitor: bool,
    ) -> Result<Value, DomainError> {
        refused(AI_QUERY_CONVERSION_NOT_SERVED_MESSAGE)
    }
}

#[async_trait]
impl ProbeNotifier for NotServed {
    async fn trigger_monitor_refresh(
        &self,
        _project_id: &str,
        _monitor_id: &str,
    ) -> Result<Value, DomainError> {
        refused(MONITOR_REFRESH_NOT_SERVED_MESSAGE)
    }
}

#[async_trait]
impl ControllerProber for NotServed {
    async fn test_connection(&self, _payload: &Value) -> Result<Value, DomainError> {
        refused(CONTROLLER_TEST_NOT_SERVED_MESSAGE)
    }

    async fn read_now(
        &self,
        _project_id: &str,
        _connection_id: &str,
    ) -> Result<Value, DomainError> {
        refused(CONTROLLER_READ_NOT_SERVED_MESSAGE)
    }
}

#[async_trait]
impl CloudConnectionClient for NotServed {
    async fn test_connection(&self, _payload: &Value) -> Result<Value, DomainError> {
        refused(CLOUD_TEST_NOT_SERVED_MESSAGE)
    }

    async fn read_now(
        &self,
        _project_id: &str,
        _connection_id: &str,
    ) -> Result<Value, DomainError> {
        refused(CLOUD_READ_NOT_SERVED_MESSAGE)
    }

    async fn run_ai_access_test(
        &self,
        _project_id: &str,
        _resource_type: &str,
        _resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        refused(AI_ACCESS_TEST_NOT_SERVED_MESSAGE)
    }
}

#[async_trait]
impl GitHubClient for NotServed {
    async fn list_installation_choices(&self, _user_id: &str) -> Result<Vec<Value>, DomainError> {
        refused(GITHUB_INSTALLATIONS_NOT_SERVED_MESSAGE)
    }
}
