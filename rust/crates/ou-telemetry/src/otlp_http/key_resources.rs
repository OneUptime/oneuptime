//! What becomes of the resources of a request before anything reads them.
//!
//! What its ingestion key makes of them: a Browser or Mobile key stands in a page or in an app,
//! so anybody can copy it. What is sent with a key pinned to a service is that service's,
//! whatever it says (Node's `PinServiceName`), and what is sent with a public key is its page's
//! or its app's and no host's, cluster's or database's (`PinRumClientResource`).
//!
//! And the name of a host. What the collector of a host's own page sends is that host's, whatever
//! the machine calls itself ([`HOST_IDENTIFIER_ATTRIBUTE`]): a host that was added by its full name
//! or its address stays one host when a collector takes over from the probe. The name has one
//! spelling (`normalizeHostNameAttributesInPlace`): Windows writes it in capital letters, and one
//! host may write it in two ways. It is kept without outer spaces and in lower case, on the host
//! and on each of its rows, which is how the host's pages and monitors ask for them.

use super::*;
use crate::correlation::{canonicalize_entity_value, HOST_IDENTIFIER_ATTRIBUTE};
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::service_resolution::{RumClientKind, RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE};

const SERVICE_NAME_ATTRIBUTE: &str = "service.name";
const HOST_NAME_ATTRIBUTE: &str = "host.name";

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

/// A request of one signal, by the resources its batches are of.
pub(super) trait OfResources: Clone {
    fn resources(&self) -> impl Iterator<Item = &OtlpResource>;
    fn resources_mut(&mut self) -> impl Iterator<Item = &mut Option<OtlpResource>>;
}

macro_rules! of_resources {
    ($($request:ty: $batches:ident),+ $(,)?) => {$(
        impl OfResources for $request {
            fn resources(&self) -> impl Iterator<Item = &OtlpResource> {
                self.$batches.iter().filter_map(|batch| batch.resource.as_ref())
            }

            fn resources_mut(&mut self) -> impl Iterator<Item = &mut Option<OtlpResource>> {
                self.$batches.iter_mut().map(|batch| &mut batch.resource)
            }
        }
    )+};
}

of_resources!(
    OtlpLogsRequest: resource_logs,
    OtlpTracesRequest: resource_spans,
    OtlpMetricsRequest: resource_metrics,
    OtlpProfilesRequest: resource_profiles,
);

/// `request` as it is read and stored: its resources as its key files them, and their hosts by
/// the names OneUptime has them under. A request that is not the caller's to change is copied
/// first, and only when something of it changes.
pub(super) fn as_kept<'a, Request: OfResources>(
    request: Cow<'a, Request>,
    policy: &TelemetryIngestionKeyPolicy,
) -> Cow<'a, Request> {
    with_hosts_as_named(filed_under_key(request, policy))
}

fn with_hosts_as_named<Request: OfResources>(request: Cow<'_, Request>) -> Cow<'_, Request> {
    let is_as_kept = |attribute: &KeyValue| {
        attribute.key != HOST_IDENTIFIER_ATTRIBUTE && host_name_to_correct(attribute).is_none()
    };
    if request
        .resources()
        .all(|resource| resource.attributes.iter().all(is_as_kept))
    {
        return request;
    }
    let mut request = request.into_owned();
    for resource in request.resources_mut().flatten() {
        name_host(&mut resource.attributes);
    }
    Cow::Owned(request)
}

/// Writes the host of `attributes` as OneUptime has it: the name its collector was installed for
/// takes the place of the machine's own, and the name has the one spelling.
fn name_host(attributes: &mut Vec<KeyValue>) {
    let installed_for = attributes.iter().find_map(name_installed_for);
    attributes.retain(|attribute| attribute.key != HOST_IDENTIFIER_ATTRIBUTE);
    if let Some(name) = installed_for {
        attributes.retain(|attribute| attribute.key != HOST_NAME_ATTRIBUTE);
        attributes.push(text_attribute(HOST_NAME_ATTRIBUTE, &name));
    }
    for attribute in attributes {
        if let Some(name) = host_name_to_correct(attribute) {
            attribute.value = AnyValue::String(name);
        }
    }
}

/// The host that `attribute` says its collector was installed for.
fn name_installed_for(attribute: &KeyValue) -> Option<String> {
    let AnyValue::String(name) = &attribute.value else {
        return None;
    };
    let is_given =
        attribute.key == HOST_IDENTIFIER_ATTRIBUTE && !ou_config::js::trim(name).is_empty();
    is_given.then(|| name.clone())
}

/// The kept spelling of the host's name in `attribute`, when it is one in another spelling.
fn host_name_to_correct(attribute: &KeyValue) -> Option<String> {
    let AnyValue::String(name) = &attribute.value else {
        return None;
    };
    if attribute.key != HOST_NAME_ATTRIBUTE {
        return None;
    }
    let kept = canonicalize_entity_value(name);
    (kept != *name).then_some(kept)
}

fn filed_under_key<'a, Request: OfResources>(
    request: Cow<'a, Request>,
    policy: &TelemetryIngestionKeyPolicy,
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
    for resource in request.resources_mut() {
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
