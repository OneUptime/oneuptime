//! What is put right in spans that their sender writes in a way of its own, as they arrive
//! (Node's `OtelTracesIngestService.ts`):
//! - the browser session in a W3C `tracestate` (`SessionTraceState.ts`)
//! - the traces of an OpenStack cloud (`openstack`)
//! - what an eBPF tracer says of queues and databases (`obi`)

mod obi;
mod openstack;

pub(crate) use openstack::{is_openstack_span, PART_ATTRIBUTES as OPENSTACK_PART_ATTRIBUTES};

use crate::otlp_codec::{compute_is_entry_span, OtlpTracesRequest, SpanItemV3};
use std::borrow::Cow;

/// Vendor key used by OneUptime BrowserRecorder in W3C `tracestate`.
pub const SESSION_TRACE_STATE_KEY: &str = "oneuptime";
/// Maximum accepted W3C `tracestate` length for session parsing (512 bytes).
pub const MAX_TRACE_STATE_LENGTH: usize = 512;
/// Maximum accepted W3C `tracestate` member count (32).
pub const MAX_TRACE_STATE_MEMBERS: usize = 32;

/// Parsed OneUptime browser session correlation fields from W3C `tracestate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTraceState {
    /// 32-hex replay session identifier (`sid:...`).
    pub session_id: String,
    /// Optional 16-hex synthetic browser parent span ID (`p:...`) to blank on entry spans.
    pub synthetic_parent_span_id: Option<String>,
}

/// Result of parsing and stripping OneUptime's `tracestate` member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSessionTraceState {
    /// Extracted session state, or `None` when absent or malformed.
    pub session_trace_state: Option<SessionTraceState>,
    /// Remaining W3C `tracestate` with EVERY `oneuptime` member removed so no
    /// session ID survives outside `SpanItemV3.sessionId` after erasure.
    pub remaining_trace_state: String,
}

/// Formats a W3C `tracestate` member carrying a session ID and optional synthetic parent ID.
pub fn build_session_trace_state_member(
    session_id: &str,
    synthetic_parent_span_id: Option<&str>,
) -> String {
    match synthetic_parent_span_id.filter(|p| !p.is_empty()) {
        Some(parent) => format!("{SESSION_TRACE_STATE_KEY}=sid:{session_id};p:{parent}"),
        None => format!("{SESSION_TRACE_STATE_KEY}=sid:{session_id}"),
    }
}

fn is_hex_len(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_all_zero(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b == b'0')
}

/// Parses and strips `oneuptime=sid:<32-hex>[;p:<16-hex>]` from a span's W3C `tracestate`
/// (exact port of `packages/Common/Utils/Rum/SessionTraceState.ts`).
pub fn parse_session_trace_state(trace_state: &str) -> ParsedSessionTraceState {
    if !trace_state.contains(SESSION_TRACE_STATE_KEY) {
        return ParsedSessionTraceState {
            session_trace_state: None,
            remaining_trace_state: trace_state.to_string(),
        };
    }

    let members: Vec<&str> = trace_state.split(',').collect();
    let is_within_bounds =
        trace_state.len() <= MAX_TRACE_STATE_LENGTH && members.len() <= MAX_TRACE_STATE_MEMBERS;

    let mut session_trace_state: Option<SessionTraceState> = None;
    let mut saw_session_member = false;
    let mut remaining = Vec::new();

    for raw_member in members {
        let member = raw_member.trim();
        if member.is_empty() {
            continue;
        }
        let (key, val_opt) = match member.find('=') {
            Some(eq) => (member[..eq].trim(), Some(&member[eq + 1..])),
            None => (member, None),
        };
        if key != SESSION_TRACE_STATE_KEY {
            remaining.push(member);
            continue;
        }
        if is_within_bounds && !saw_session_member {
            if let Some(val) = val_opt {
                session_trace_state = read_session_member_value(val);
            }
        }
        saw_session_member = true;
    }

    ParsedSessionTraceState {
        session_trace_state,
        remaining_trace_state: remaining.join(","),
    }
}

fn read_session_member_value(value: &str) -> Option<SessionTraceState> {
    let mut session_id: Option<String> = None;
    let mut synthetic_parent_span_id: Option<String> = None;

    for raw_field in value.split(';') {
        let field = raw_field.trim();
        let Some(colon) = field.find(':') else {
            continue;
        };
        let name = &field[..colon];
        let field_value = field[colon + 1..].to_ascii_lowercase();
        if name == "sid" && session_id.is_none() {
            if !is_hex_len(&field_value, 32) {
                return None;
            }
            session_id = Some(field_value);
        } else if name == "p"
            && synthetic_parent_span_id.is_none()
            && is_hex_len(&field_value, 16)
            && !is_all_zero(&field_value)
        {
            synthetic_parent_span_id = Some(field_value);
        }
    }

    let sid = session_id?;
    if is_all_zero(&sid) {
        return None;
    }
    Some(SessionTraceState {
        session_id: sid,
        synthetic_parent_span_id,
    })
}

/// Puts right what the resources of a request's spans say, before anything reads them: the row of
/// a service, the keys and every stored span take their names from there. A tracer's own calls to
/// what it traces are left out.
pub fn repair_request(mut request: Cow<'_, OtlpTracesRequest>) -> Cow<'_, OtlpTracesRequest> {
    openstack::name_services(&mut request);
    obi::leave_out_inspector_spans(&mut request);
    request
}

/// Puts right a span that its sender wrote in a way of its own, before drop filters, scrub rules
/// and pipelines read it. `false`: the span is not stored.
pub fn apply_span_repairs(row: &mut SpanItemV3) -> bool {
    if let Some(sender) = openstack::sender_of(row) {
        return openstack::read_span(sender, row);
    }
    if obi::is_obi_span(&row.attributes) {
        obi::read_span(row);
        attributes_changed(row);
    }
    true
}

/// What a row holds beside its attributes and its kind, and is read from them.
fn attributes_changed(row: &mut SpanItemV3) {
    let attributes = &row.attributes;
    row.nested_attributes
        .retain(|key| attributes.contains_key(key));
    row.attribute_keys = attributes.keys().cloned().collect();
    row.is_entry_span = compute_is_entry_span(row.is_root_span, row.kind.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_tracestate_extracts_session_blanks_browser_parent_and_strips_member() {
        let member = build_session_trace_state_member(
            "0123456789abcdef0123456789abcdef",
            Some("fedcba9876543210"),
        );
        let parsed = parse_session_trace_state(&format!("vendor=abc, {member}, other=1"));
        assert_eq!(
            parsed.session_trace_state,
            Some(SessionTraceState {
                session_id: "0123456789abcdef0123456789abcdef".to_string(),
                synthetic_parent_span_id: Some("fedcba9876543210".to_string()),
            })
        );
        assert_eq!(parsed.remaining_trace_state, "vendor=abc,other=1");

        // Oversized or malformed oneuptime members are STILL stripped so no id leaks.
        let malformed = parse_session_trace_state("oneuptime=sid:not-hex,vendor=ok");
        assert!(malformed.session_trace_state.is_none());
        assert_eq!(malformed.remaining_trace_state, "vendor=ok");
    }
}
