//! What becomes of the resources of a request before anything reads them.
//!
//! What its ingestion key makes of them: a Browser or Mobile key stands in a page or in an app,
//! so anybody can copy it. What is sent with a key pinned to a service is that service's,
//! whatever it says (Node's `PinServiceName`), and what is sent with a public key is its page's
//! or its app's and no host's, cluster's or database's (`PinRumClientResource`). A record's own
//! attributes are stored beside its resource's, whose names begin with `resource.`, so none of
//! them may say there what the resource may not.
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

/// What a resource says is stored under this, before its own name.
const RESOURCE_PREFIX: &str = "resource.";
/// What OneUptime itself says of a record: whose it is (`resolve_resource_stamps`).
const STAMP_PREFIXES: [&str; 6] = [
    "oneuptime.service.",
    "oneuptime.host.",
    "oneuptime.docker.",
    "oneuptime.podman.",
    "oneuptime.kubernetes.",
    "oneuptime.database.",
];
/// What each of them begins with.
const NAMES_OF_A_RESOURCE: [&str; 2] = ["resource", "oneuptime"];
/// As many bytes of a map's name tell what its entries may say: all that is looked for is
/// shorter.
const TELLING_BYTES_OF_A_NAME: usize = 64;

/// A request of one signal, by the resources its batches are of and by its records.
pub(super) trait OfResources: Clone {
    fn resources(&self) -> impl Iterator<Item = &OtlpResource>;
    fn resources_mut(&mut self) -> impl Iterator<Item = &mut Option<OtlpResource>>;
    /// Leaves out of its records what they may not say.
    fn correct_records(&mut self, may_say: &MaySay);
}

macro_rules! of_resources {
    ($($request:ty: $batches:ident, $correct_records:path);+ $(;)?) => {$(
        impl OfResources for $request {
            fn resources(&self) -> impl Iterator<Item = &OtlpResource> {
                self.$batches.iter().filter_map(|batch| batch.resource.as_ref())
            }

            fn resources_mut(&mut self) -> impl Iterator<Item = &mut Option<OtlpResource>> {
                self.$batches.iter_mut().map(|batch| &mut batch.resource)
            }

            fn correct_records(&mut self, may_say: &MaySay) {
                $correct_records(self, may_say);
            }
        }
    )+};
}

of_resources!(
    OtlpLogsRequest: resource_logs, correct_logs;
    OtlpTracesRequest: resource_spans, correct_spans;
    OtlpMetricsRequest: resource_metrics, correct_points;
    OtlpProfilesRequest: resource_profiles, correct_profiles;
);

fn correct_logs(request: &mut OtlpLogsRequest, may_say: &MaySay) {
    let batches = request.resource_logs.iter_mut();
    let scopes = batches.flat_map(|batch| &mut batch.scope_logs);
    for record in scopes.flat_map(|scope| &mut scope.log_records) {
        may_say.correct(&mut record.attributes);
    }
}

fn correct_spans(request: &mut OtlpTracesRequest, may_say: &MaySay) {
    let batches = request.resource_spans.iter_mut();
    let scopes = batches.flat_map(|batch| &mut batch.scope_spans);
    for span in scopes.flat_map(|scope| &mut scope.spans) {
        may_say.correct(&mut span.attributes);
        for event in &mut span.events {
            may_say.correct(&mut event.attributes);
        }
        for link in &mut span.links {
            may_say.correct(&mut link.attributes);
        }
    }
}

fn correct_points(request: &mut OtlpMetricsRequest, may_say: &MaySay) {
    let batches = request.resource_metrics.iter_mut();
    let scopes = batches.flat_map(|batch| &mut batch.scope_metrics);
    for metric in scopes.flat_map(|scope| &mut scope.metrics) {
        metric
            .data
            .each_attributes_mut(|attributes| may_say.correct(attributes));
    }
}

/// The attributes of profiles are in one table, where each is found by its place: one that is
/// left out keeps its place and has no name.
fn correct_profiles(request: &mut OtlpProfilesRequest, may_say: &MaySay) {
    const NO_TEXT: i32 = -1;
    let dictionary = &mut request.dictionary;
    let names = dictionary.string_table.iter();
    let is_left_out: Vec<bool> = names
        .map(|name| may_be_a_resource_s(name) && !may_say.says(&normalized(name)))
        .collect();
    for attribute in &mut dictionary.attribute_table {
        let name = usize::try_from(attribute.key_strindex).ok();
        if name.and_then(|name| is_left_out.get(name)) == Some(&true) {
            attribute.key_strindex = NO_TEXT;
        }
    }
}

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
    request.correct_records(&MaySay {
        client: public_key_client,
        is_pinned: pinned_service_name.is_some(),
    });
    for resource in request.resources_mut() {
        let attributes = &mut resource
            .get_or_insert_with(OtlpResource::default)
            .attributes;
        if let Some(name) = pinned_service_name {
            attributes.retain(|attribute| normalized(&attribute.key) != SERVICE_NAME_ATTRIBUTE);
            attributes.push(text_attribute(SERVICE_NAME_ATTRIBUTE, name));
        }
        if let Some(client) = public_key_client {
            attributes
                .retain(|attribute| says_a_client_of_itself(&normalized(&attribute.key), client));
            attributes.push(text_attribute(
                RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE,
                client.as_str(),
            ));
        }
    }
    Cow::Owned(request)
}

/// What the records sent with a key may say, when the key is pinned to a service or public.
pub(super) struct MaySay {
    /// The kind of client a public key is for.
    client: Option<RumClientKind>,
    /// Whether the key is pinned to a service.
    is_pinned: bool,
}

impl MaySay {
    /// Leaves out of a record's `attributes` what it may not say.
    fn correct(&self, attributes: &mut Vec<KeyValue>) {
        attributes.retain_mut(|attribute| {
            !may_be_a_resource_s(&attribute.key)
                || self.keeps(&normalized(&attribute.key), &mut attribute.value)
        });
    }

    /// Whether anything is left of `value`, sent as `name`: a map is stored as one attribute
    /// for each of its entries, so those are left out of it that may not be said.
    fn keeps(&self, name: &str, value: &mut AnyValue) -> bool {
        match value {
            AnyValue::KvList(entries) if !entries.is_empty() => {
                let name = &name[..name.floor_char_boundary(TELLING_BYTES_OF_A_NAME)];
                entries.retain_mut(|entry| {
                    let name = format!("{name}.{}", normalized(&entry.key));
                    self.keeps(&name, &mut entry.value)
                });
                !entries.is_empty()
            }
            _ => self.says(name),
        }
    }

    /// Whether a record may have an attribute of this normalized `name`. A page's or an app's
    /// record says under `resource.` what its resource may, and what it names in one word, as
    /// they do of what they fetch (`resource.url`). Names of more parts, and of an id or a name,
    /// are those of hosts, clusters, clouds and the like.
    fn says(&self, name: &str) -> bool {
        let Some(said) = name.strip_prefix(RESOURCE_PREFIX) else {
            let is_stamp = || STAMP_PREFIXES.iter().any(|stamp| name.starts_with(stamp));
            return self.client.is_none() || !is_stamp();
        };
        if self.is_pinned && said == SERVICE_NAME_ATTRIBUTE {
            return false;
        }
        let names_a_resource =
            || said.contains('.') || said.ends_with("_id") || said.ends_with("_name");
        self.client
            .is_none_or(|client| says_a_client_of_itself(said, client) || !names_a_resource())
    }
}

/// Whether `key` begins as the attributes do that [`MaySay`] is about. Few do, and no other
/// costs more than this.
fn may_be_a_resource_s(key: &str) -> bool {
    let key = ou_config::js::trim(key).as_bytes();
    NAMES_OF_A_RESOURCE.iter().any(|name| {
        key.get(..name.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(name.as_bytes()))
    })
}

/// A key as it is compared: no reader of a row may be led past the pin by its case or by the
/// space around it.
fn normalized(key: &str) -> String {
    ou_config::js::trim(key).to_lowercase()
}

/// Whether a resource's attribute of this normalized `key` is one a client says about itself.
fn says_a_client_of_itself(key: &str, client: RumClientKind) -> bool {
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
