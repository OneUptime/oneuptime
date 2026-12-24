//! What an ingestion key makes of the resources sent with it, before anything reads them.
//!
//! A Browser or Mobile key stands in a page or in an app, so anybody can copy it. What is sent
//! with a key pinned to a service is that service's, whatever it says (Node's
//! `PinServiceName`), and what is sent with a public key is its page's or its app's and no
//! host's, cluster's or database's (`PinRumClientResource`).

use super::*;
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::service_resolution::{RumClientKind, RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE};

const SERVICE_NAME_ATTRIBUTE: &str = "service.name";

/// What a page or an app says about itself: its service, its SDK, its deployment, its session,
/// its user agent, the visitor it runs for, and its labels. None names a host, a cluster, a
/// cloud resource or a database.
const CLIENT_ATTRIBUTE_PREFIXES: [&str; 8] = [
    "service.",
    "telemetry.",
    "deployment.",
    "session.",
    "user_agent.",
    "user.",
    "enduser.",
    "oneuptime.label.",
];
/// What only a page says about itself.
const BROWSER_ATTRIBUTE_PREFIXES: [&str; 1] = ["browser."];
/// What only an app says about itself.
const MOBILE_ATTRIBUTE_PREFIXES: [&str; 6] = ["device.", "os.", "app.", "android.", "ios.", "rum."];

/// `request` as its key files it: every resource of it, as `resources` lists them. A request
/// that is not the caller's to change is copied first, and only for a key that changes it.
pub(super) fn filed_under_key<'a, Request: Clone>(
    request: Cow<'a, Request>,
    policy: &TelemetryIngestionKeyPolicy,
    resources: impl FnOnce(&mut Request) -> Vec<&mut Option<OtlpResource>>,
) -> Cow<'a, Request> {
    let pinned_service_name = policy
        .pinned_service_name
        .as_deref()
        .map(ou_config::js::trim)
        .filter(|name| !name.is_empty());
    let public_key_client = RumClientKind::of_key(policy.key_type);
    if pinned_service_name.is_none() && public_key_client.is_none() {
        return request;
    }
    let mut request = request.into_owned();
    for resource in resources(&mut request) {
        let attributes = &mut resource
            .get_or_insert_with(OtlpResource::default)
            .attributes;
        if let Some(name) = pinned_service_name {
            attributes.retain(|attribute| normalized(&attribute.key) != SERVICE_NAME_ATTRIBUTE);
            attributes.push(text_attribute(SERVICE_NAME_ATTRIBUTE, name));
        }
        if let Some(client) = public_key_client {
            attributes.retain(|attribute| says_a_client_of_itself(&attribute.key, client));
            attributes.push(text_attribute(
                RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE,
                client.as_str(),
            ));
        }
    }
    Cow::Owned(request)
}

/// A key as it is compared: no reader of a row may be led past the pin by its case or by the
/// space around it.
fn normalized(key: &str) -> String {
    ou_config::js::trim(key).to_lowercase()
}

fn says_a_client_of_itself(key: &str, client: RumClientKind) -> bool {
    let key = normalized(key);
    let of_its_kind: &[&str] = match client {
        RumClientKind::Browser => &BROWSER_ATTRIBUTE_PREFIXES,
        RumClientKind::Mobile => &MOBILE_ATTRIBUTE_PREFIXES,
    };
    CLIENT_ATTRIBUTE_PREFIXES
        .iter()
        .chain(of_its_kind)
        .any(|prefix| key.starts_with(prefix))
}

fn text_attribute(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    }
}
