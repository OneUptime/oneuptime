//! OBI's own calls to the inspector of a Node.js program (Node's `ObiNodeInspectorSpan.ts`). To
//! link a program's requests to the calls they make, OBI puts a small agent into the program
//! through its inspector: over one connection from 127.0.0.1 to port 9229 it asks for the version
//! and the list, and then opens the debugger's address that the list gave. From 0.14 on it reports
//! those requests as the program's, with two spans of their waiting under each.
//!
//! They are traces that nobody made, so they are left out with what is under them. Only a request
//! of a loopback client to exactly those paths of that port counts, answered by the program: a
//! program's own calls to such an address are its own.

use super::DISTRO_NAME;
use crate::otlp_codec::{
    span_kind_to_str, AnyValue, KeyValue, OtlpSpan, OtlpTracesRequest, ResourceSpans,
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

const INSPECTOR_PORT: &str = "9229";
const DISCOVERY_PATHS: [&str; 2] = ["/json/version", "/json/list"];
const SWITCHING_PROTOCOLS: &str = "101";
/// The spans that OBI writes under a request that waited to run.
const PARTS_OF_A_REQUEST: [&str; 2] = ["in queue", "processing"];

/// Leaves OBI's own calls to an inspector out of a request, before its spans are read. A child can
/// come ahead of its parent, so the whole request is looked through first.
pub(in crate::span_repair) fn leave_out_inspector_spans(request: &mut Cow<'_, OtlpTracesRequest>) {
    // The span ids of the calls, by their traces.
    let mut calls: HashMap<String, HashSet<String>> = HashMap::new();
    for block in request.resource_spans.iter().filter(|block| is_obis(block)) {
        for span in block.scope_spans.iter().flat_map(|spans| &spans.spans) {
            if is_inspector_call(span) {
                let of_trace = calls.entry(span.trace_id.clone()).or_default();
                of_trace.insert(span.span_id.clone());
            }
        }
    }
    if calls.is_empty() {
        return;
    }
    let is_call = |trace: &str, span: &str| calls.get(trace).is_some_and(|ids| ids.contains(span));
    let blocks = request.to_mut().resource_spans.iter_mut();
    for block in blocks.filter(|block| is_obis(block)) {
        for spans in &mut block.scope_spans {
            spans.spans.retain(|span| {
                let is_part = PARTS_OF_A_REQUEST.contains(&span.name.as_str())
                    && span_kind_to_str(span.kind) == "SPAN_KIND_INTERNAL"
                    && is_call(&span.trace_id, &span.parent_span_id);
                !is_part && !is_call(&span.trace_id, &span.span_id)
            });
        }
    }
}

fn is_obis(block: &ResourceSpans) -> bool {
    let attributes = block.resource.as_ref().map(|resource| &resource.attributes);
    attributes.is_some_and(|attributes| is_said(attributes, "telemetry.distro.name", DISTRO_NAME))
}

fn is_inspector_call(span: &OtlpSpan) -> bool {
    let attributes = &span.attributes;
    if span_kind_to_str(span.kind) != "SPAN_KIND_SERVER"
        || !span.parent_span_id.is_empty()
        || !is_said(attributes, "server.port", INSPECTOR_PORT)
        || !is_said(attributes, "http.request.method", "GET")
    {
        return false;
    }
    let is_loopback = value(attributes, "client.address")
        .or_else(|| value(attributes, "network.peer.address"))
        .and_then(|address| address.parse::<IpAddr>().ok())
        .is_some_and(|address| address.to_canonical().is_loopback());
    is_loopback
        && value(attributes, "url.path").is_some_and(|path| {
            DISCOVERY_PATHS.contains(&path.as_ref())
                || (is_target(&path)
                    && is_said(attributes, "http.response.status_code", SWITCHING_PROTOCOLS))
        })
}

fn is_said(attributes: &[KeyValue], key: &str, expected: &str) -> bool {
    value(attributes, key).is_some_and(|value| value == expected)
}

fn value<'a>(attributes: &'a [KeyValue], key: &str) -> Option<Cow<'a, str>> {
    let attribute = attributes.iter().find(|attribute| attribute.key == key)?;
    Some(match &attribute.value {
        AnyValue::String(text) => Cow::Borrowed(text),
        other => Cow::Owned(other.to_attr_string()),
    })
}

/// The path of a debugger's address: the target's UUID.
fn is_target(path: &str) -> bool {
    path.strip_prefix('/')
        .is_some_and(|id| id.len() == 36 && uuid::Uuid::try_parse(id).is_ok())
}
