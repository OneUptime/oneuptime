//! Dynamic MCP tool, resource, and prompt catalog driven directly by `ou-schema-ir`.
//!
//! - Generates typed CRUD tools for all `@EnableMCP` Postgres tables (up to 6 per table,
//!   omitting `update_*` when a model has 0 updatable columns) and read-only `list_*`/`count_*`
//!   tools for all `@EnableMCP` ClickHouse analytics tables.
//! - Offers the tools of the toolsets a request names (`toolsets.rs`).
//! - Enforces `MCP_READ_ONLY` and `MCP_ALLOW_DESTRUCTIVE`.

use crate::toolsets;
use ou_schema_ir::{ch_tables, pg_tables, ChTableDescriptor, PgTableDescriptor};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

mod execution;
#[cfg(any(test, feature = "testkit"))]
mod in_memory;
pub(crate) mod listed_order;

pub(crate) use execution::{
    extract_owners_on_create, extract_written, takes_owners_on_create, OWNER_TEAMS_ON_CREATE_KEY,
    OWNER_USERS_ON_CREATE_KEY,
};
pub use execution::{not_run_message, McpToolBackend, McpToolFailure, ToolExecutionContext};
#[cfg(any(test, feature = "testkit"))]
pub use in_memory::InMemoryMcpBackend;

/// Default pagination limit for MCP `list_*` tools.
pub const LIST_DEFAULT_LIMIT: usize = 10;
/// Maximum pagination limit for MCP `list_*` tools.
pub const LIST_MAX_LIMIT: usize = 100;

/// Access tier required by an MCP tool (enforced by `RequestGate` before JSON-RPC dispatch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpToolAccess {
    /// No authentication required (`oneuptime_help`, docs, public status pages).
    Public,
    /// Requires authentication with `mcp:read` (or API key).
    Read,
    /// Requires authentication with `mcp:write` (or write-capable API key).
    Write,
}

/// Operation kind of a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpOperation {
    /// Creates a new record.
    Create,
    /// Reads a single record by ID.
    Read,
    /// Lists records with filters/pagination.
    List,
    /// Updates an existing record.
    Update,
    /// Deletes a record (destructive).
    Delete,
    /// Counts matching records.
    Count,
    /// Curated non-CRUD helper/workflow/SRE action.
    Custom,
}

/// MCP ToolAnnotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    /// Human-readable title.
    pub title: String,
    /// True if tool performs no state mutation.
    pub read_only_hint: bool,
    /// True if tool performs irreversible/destructive mutation (`delete_*`).
    pub destructive_hint: bool,
    /// True if repeated identical calls have the same effect. A tool that does not promise it
    /// is listed without the hint.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub idempotent_hint: bool,
    /// True if tool reaches external systems outside OneUptime.
    pub open_world_hint: bool,
}

impl ToolAnnotations {
    /// A tool that changes nothing.
    pub(crate) const fn reads(title: String) -> Self {
        Self {
            title,
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: false,
            open_world_hint: false,
        }
    }

    /// A tool that changes something. Each says that it is destructive, so that a client asks a
    /// person before it runs one (`ToolAnnotations.ts`). It is `idempotent` when the same call a
    /// second time changes nothing more, and `reaches_outside` when people outside the project
    /// see or are sent what it changes, or OneUptime is sent to an address outside it.
    pub(crate) const fn writes(title: String, idempotent: bool, reaches_outside: bool) -> Self {
        Self {
            title,
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: idempotent,
            open_world_hint: reaches_outside,
        }
    }
}

/// Complete MCP tool descriptor in the catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDescriptor {
    /// Exact MCP tool name (e.g. `list_incidents`, `create_monitor`).
    pub name: String,
    /// Concise tool description.
    pub description: String,
    /// JSON Schema for tool arguments.
    pub input_schema: Value,
    /// MCP tool annotations.
    pub annotations: ToolAnnotations,
    /// Access gate tier (`Public`, `Read`, `Write`).
    pub access: McpToolAccess,
    /// Operation classification.
    pub operation: McpOperation,
    /// Backing Schema-IR table name when generated from PG or CH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_name: Option<String>,
    /// Backing CRUD API path when generated from Schema-IR.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crud_api_path: Option<String>,
    /// Required permissions (at least one must be held by caller, unless master admin or public).
    #[serde(skip_serializing)]
    pub required_permissions: Vec<String>,
    /// Whether this tool belongs to ClickHouse analytics storage.
    #[serde(skip_serializing)]
    pub is_analytics: bool,
}

impl McpToolDescriptor {
    /// The tool as `tools/list` lists it (`handleListTools`): its name, description and input
    /// schema, and its title both beside them and in its annotations, where clients look for it
    /// (`getListedToolAnnotations`). Node leaves the title out of a tool that has none; every
    /// tool here has one.
    pub fn to_mcp_wire_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "title": self.annotations.title,
            "annotations": self.annotations
        })
    }

    /// Whether `name` is this tool's, or was in the first releases with this server.
    pub(crate) fn is_called(&self, name: &str) -> bool {
        name_now(name) == self.name
    }

    /// True if this tool mutates state.
    pub const fn is_mutating(&self) -> bool {
        matches!(self.access, McpToolAccess::Write) || !self.annotations.read_only_hint
    }
}

/// Server-level write safety policy (`MCP_READ_ONLY`, `MCP_ALLOW_DESTRUCTIVE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WritePolicy {
    /// When `true` (`MCP_READ_ONLY=true`), all mutating tools are stripped and refused.
    pub read_only: bool,
    /// When `false` (`MCP_ALLOW_DESTRUCTIVE=false`), all `delete_*` tools are stripped and refused.
    pub allow_destructive: bool,
}

impl Default for WritePolicy {
    fn default() -> Self {
        Self {
            read_only: false,
            allow_destructive: true,
        }
    }
}

impl WritePolicy {
    /// Whether this server offers `tool` under its policy (`applyWritePolicy`): with
    /// `MCP_READ_ONLY`, no tool that creates, updates or deletes, or says it is not read-only;
    /// with `MCP_ALLOW_DESTRUCTIVE` false, no delete tool - and not every tool whose
    /// `destructiveHint` is set, as Node keeps the create and update tools then.
    pub const fn allows_tool(&self, tool: &McpToolDescriptor) -> bool {
        let writes = matches!(
            tool.operation,
            McpOperation::Create | McpOperation::Update | McpOperation::Delete
        ) || !tool.annotations.read_only_hint;
        let deletes = matches!(tool.operation, McpOperation::Delete);
        !(self.read_only && writes) && !(!self.allow_destructive && deletes)
    }

    /// What a caller is told of a tool this policy took off the server (`getWritePolicyRefusal`):
    /// which switch did it, and where the change can still be made.
    pub const fn refusal(&self) -> &'static str {
        if self.read_only {
            return "This OneUptime server's MCP tools only read (its operator set MCP_READ_ONLY), and this tool makes changes, so it is turned off here. Make the change in OneUptime itself, or ask whoever runs this server.";
        }
        "This OneUptime server's MCP tools do not delete anything (its operator set MCP_ALLOW_DESTRUCTIVE to false), and this tool deletes, so it is turned off here. Make the change in OneUptime itself, or ask whoever runs this server."
    }
}

/// What JavaScript's `String.prototype.trim` takes off a string's ends: its white space and
/// line terminators, which are not quite Rust's (`U+FEFF` is one, `U+0085` is not).
pub(crate) const fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// What a retired legacy alias in [`RETIRED_LEGACY_TOOL_ALIASES`] resolves to: why this server
/// does not offer it, and any tracking issue if applicable. All 92 active Node hand-written MCP
/// tools are offered directly; only the retired earlier Rust aliases remain in this list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitsOn {
    /// Why, in words an agent can pass on.
    pub why: &'static str,
    /// The issue's address; none for a retired legacy alias superseded by its canonical name.
    pub issue: Option<&'static str>,
}

/// Explanation for a retired legacy alias in [`RETIRED_LEGACY_TOOL_ALIASES`].
pub fn waits_on(name: &str) -> WaitsOn {
    let renamed = |why: &'static str| WaitsOn { why, issue: None };
    match name {
        "sre_trace_waterfall" => {
            renamed("it is this server's earlier name for get_trace: call get_trace instead.")
        }
        "sre_metric_anomaly" => renamed(
            "it is this server's earlier name for baseline_anomaly: call baseline_anomaly instead.",
        ),
        "sre_top_exceptions" => renamed(
            "it is this server's earlier name for top_exceptions: call top_exceptions instead.",
        ),
        "sre_log_histogram" => renamed(
            "it is this server's earlier name for log_histogram: call log_histogram instead.",
        ),
        "sre_profile_hotspots" => renamed(
            "it is this server's earlier name for get_profile_hotspots: call get_profile_hotspots instead.",
        ),
        "sre_recent_changes" => renamed(
            "it is this server's earlier name for recent_changes: call recent_changes instead.",
        ),
        "list_auto_remediations" => renamed(
            "it is this server's earlier name for list_auto_remediation_suggestions: call list_auto_remediation_suggestions instead.",
        ),
        _ => renamed("this tool name has been retired on this server."),
    }
}

/// Intentionally retired legacy tool aliases that this server offered before Node's canonical
/// hand-written tool names (`SreIntelligenceTools`, `ClosedLoopTools`) were restored (#14465).
///
/// All 92 active Node hand-written MCP tools are now offered directly. None of these 7 legacy
/// aliases is listed in `tools/list`; calling one returns an explicit in-band error pointing
/// the caller to its canonical replacement name.
pub const RETIRED_LEGACY_TOOL_ALIASES: &[&str] = &[
    // Retired aliases superseded by Node's canonical tool names
    "sre_trace_waterfall",
    "sre_metric_anomaly",
    "sre_top_exceptions",
    "sre_log_histogram",
    "sre_profile_hotspots",
    "sre_recent_changes",
    "list_auto_remediations",
];

/// The names the first releases with this server gave six tools that have their earlier names
/// again. People wrote them down in the lists of tools their agents may use, so a call takes
/// them; they are never listed.
const FIRST_RELEASE_NAMES: [(&str, &str); 6] = [
    ("list_on_call_policies", "list_on_call_duty_policies"),
    ("count_on_call_policies", "count_on_call_duty_policies"),
    (
        "list_on_call_schedules",
        "list_on_call_duty_policy_schedules",
    ),
    (
        "count_on_call_schedules",
        "count_on_call_duty_policy_schedules",
    ),
    (
        "list_maintenance_events",
        "list_scheduled_maintenance_events",
    ),
    (
        "count_maintenance_events",
        "count_scheduled_maintenance_events",
    ),
];

/// The name a tool goes by now, when `name` is one of the first releases'.
fn name_now(name: &str) -> &str {
    FIRST_RELEASE_NAMES
        .into_iter()
        .find(|(first, _)| *first == name)
        .map_or(name, |(_, tool)| tool)
}

/// Why a `tools/call` was not run, as Node's tool handler says it (`resolveUnavailableTool`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCallRefusal {
    /// A tool the server's write policy took off: answered in-band, as an error result, so the
    /// agent reads why.
    TurnedOff(WritePolicy),
    /// A tool in toolsets the request did not name: a JSON-RPC "Method not found".
    NotInToolsets {
        /// The tool asked for.
        name: String,
        /// The toolsets that hold it.
        toolsets: Vec<&'static str>,
    },
    /// No tool of that name: a JSON-RPC "Method not found".
    Unknown {
        /// The name asked for.
        name: String,
        /// The closest names the request may call. They are looked for only once somebody is
        /// told of them ([`McpCatalog::closest_tools`]).
        suggestions: Vec<String>,
    },
    /// A retired legacy tool alias ([`RETIRED_LEGACY_TOOL_ALIASES`]): answered in-band, as an
    /// error result pointing to its canonical replacement name, so the agent reads that nothing
    /// was done and why.
    NotOfferedYet {
        /// The tool asked for.
        name: String,
        /// Why this server does not offer it, and where that is tracked.
        waits_on: WaitsOn,
    },
}

/// What an agent is told to do after calling a tool this server does not offer yet.
pub const NOT_OFFERED_YET_SUGGESTION: &str = "Do not retry this tool, and do not tell the person it worked: nothing was done. Tell them this OneUptime server does not offer it yet, and do it another way - in the OneUptime dashboard, or with the tools tools/list offers.";

impl ToolCallRefusal {
    /// What the caller is told.
    pub fn message(&self) -> String {
        match self {
            Self::TurnedOff(policy) => policy.refusal().to_string(),
            Self::NotInToolsets { name, toolsets } => match toolsets.split_first() {
                None => format!("Tool '{name}' is not enabled in the requested toolsets. Connect with ?toolsets=all to enable every tool."),
                Some((primary, rest)) => {
                    let hint = match rest.is_empty() {
                        true => " (or use ?toolsets=all)".to_string(),
                        false => format!(" (available in: {}, or use ?toolsets=all)", toolsets.join(", ")),
                    };
                    format!("Tool '{name}' is not enabled in the requested toolsets. Connect with ?toolsets={primary}{hint} to enable it.")
                }
            },
            Self::Unknown { name, suggestions } => {
                let did_you_mean = match suggestions.is_empty() {
                    true => String::new(),
                    false => format!(" Did you mean: {}?", suggestions.join(", ")),
                };
                format!("Unknown tool: {name}.{did_you_mean} Use 'oneuptime_list_resources' or 'oneuptime_help' to see available tools.")
            }
            Self::NotOfferedYet { name, waits_on } => match waits_on.issue {
                Some(issue) => format!(
                    "The '{name}' tool is not available on this OneUptime server yet: {} Nothing was done. It is tracked in {issue}.",
                    waits_on.why
                ),
                None => format!(
                    "The '{name}' tool is not available on this OneUptime server: {} Nothing was done.",
                    waits_on.why
                ),
            },
        }
    }
}

/// The edit distance between two strings, counted in UTF-16 units as JavaScript strings count
/// (`levenshteinDistance`).
fn levenshtein_distance(a: &[u16], b: &[u16]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A name's lowercase words, split at anything that is not a letter or digit.
fn name_tokens(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|token| !token.is_empty())
        .collect()
}

/// The longest name that others are suggested for, in bytes. The longest of a tool has 44, and a
/// name is compared with that of every tool letter by letter.
const MAX_NAME_TO_COMPARE_BYTES: usize = 64;

/// Up to `max_results` tool names closest to `query`, as Node's `findClosestToolNames` scores
/// them: edit distance and shared words, and a bonus when one name holds the other; the best
/// first, ties in collation order. None for a query that is longer than any name.
pub fn find_closest_tool_names(
    query: &str,
    candidates: &[&str],
    max_results: usize,
) -> Vec<String> {
    let query = query.trim_matches(is_js_whitespace);
    if query.is_empty() || query.len() > MAX_NAME_TO_COMPARE_BYTES {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let needle_units = utf16(&needle);
    let needle_tokens: Vec<&str> = name_tokens(&needle);
    let mut needle_token_set: Vec<&str> = Vec::new();
    for token in &needle_tokens {
        if !needle_token_set.contains(token) {
            needle_token_set.push(token);
        }
    }
    let mut scored: Vec<(f64, &str)> = Vec::new();
    for candidate in candidates {
        let lower = candidate.to_lowercase();
        let lower_units = utf16(&lower);
        let max_len = needle_units.len().max(lower_units.len());
        let distance = levenshtein_distance(&needle_units, &lower_units);
        let edit_sim = 1.0 - distance as f64 / max_len as f64;
        let candidate_tokens = name_tokens(&lower);
        let mut matched = 0.0;
        for token in &candidate_tokens {
            if needle_token_set.contains(token) {
                matched += 1.0;
                continue;
            }
            let near = needle_token_set.iter().any(|nt| {
                nt.encode_utf16().count() >= 3
                    && (token.starts_with(nt)
                        || nt.starts_with(token)
                        || levenshtein_distance(&utf16(nt), &utf16(token)) <= 1)
            });
            if near {
                matched += 0.7;
            }
        }
        let mut union: Vec<&str> = needle_token_set.clone();
        for token in &candidate_tokens {
            if !union.contains(token) {
                union.push(token);
            }
        }
        let token_sim = matched / union.len().max(1) as f64;
        let contains_bonus = match lower.contains(&needle) || needle.contains(&lower) {
            true => 0.2,
            false => 0.0,
        };
        let score = edit_sim * 0.55 + token_sim * 0.45 + contains_bonus;
        if score >= 0.45 {
            scored.push((score, candidate));
        }
    }
    scored.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| collation_key(a.1).cmp(&collation_key(b.1)))
    });
    scored
        .into_iter()
        .take(max_results)
        .map(|(_, name)| name.to_string())
        .collect()
}

/// A tool name's order as `localeCompare` sorts it: ICU's root collation puts `_` before the
/// digits and the digits before the letters, where byte order puts the digits first.
fn collation_key(name: &str) -> Vec<u32> {
    name.chars()
        .map(|c| match c {
            '_' => 0,
            '0'..='9' => 1 + (u32::from(c) - u32::from('0')),
            'a'..='z' => 11 + (u32::from(c) - u32::from('a')),
            other => 100 + u32::from(other),
        })
        .collect()
}

/// A name as Node's `sanitizeToolName` writes it: camelCase split, lowercased, every run of other
/// characters one underscore, none at either end.
pub fn tool_name_form(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut previous_lower = false;
    for ch in name.chars() {
        if ch.is_ascii_uppercase() && previous_lower {
            out.push('_');
        }
        previous_lower = ch.is_ascii_lowercase();
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    let mut collapsed = String::with_capacity(out.len());
    for ch in out.chars() {
        if !(ch == '_' && collapsed.ends_with('_')) {
            collapsed.push(ch);
        }
    }
    collapsed.trim_matches('_').to_owned()
}

/// The MCP tool registry compiled from `ou-schema-ir`. Tools only: Node's MCP server offers no
/// resources or prompts (`createMCPServerInstance` declares the tools capability alone).
#[derive(Debug)]
pub struct McpCatalog {
    tools: Vec<McpToolDescriptor>,
    /// Each of the tools as `tools/list` lists it. A request may ask for the list a hundred times,
    /// so it is written once and not for each of them.
    listed: Vec<String>,
    by_name: HashMap<String, usize>,
    /// The tools OneUptime's MCP server offers that this one does not offer yet, each with why:
    /// never listed, and refused when called.
    not_offered: BTreeMap<String, WaitsOn>,
    #[cfg(any(test, feature = "testkit"))]
    pg_mcp_table_count: usize,
    #[cfg(any(test, feature = "testkit"))]
    ch_mcp_table_count: usize,
}

impl Default for McpCatalog {
    fn default() -> Self {
        Self::build_from_schema_ir()
    }
}

impl McpCatalog {
    /// Dynamically builds the entire MCP catalog from `ou-schema-ir` (`PgTableDescriptor::enable_mcp`
    /// and `ChTableDescriptor::enable_mcp`) plus curated static SRE/Ops/Docs/Public tools.
    pub fn build_from_schema_ir() -> Self {
        let mut tools = Vec::new();
        let mut by_name: HashMap<String, usize> = HashMap::new();
        // The first tool of a name is kept (`generateAllTools` skips a later one of the same).
        let mut push_unique = |tool: McpToolDescriptor| {
            by_name.entry(tool.name.clone()).or_insert_with(|| {
                tools.push(tool);
                tools.len() - 1
            });
        };

        // The records' tools, then the telemetry's, then the hand-written ones, as Node listed
        // them.
        let mut records: Vec<&PgTableDescriptor> = pg_tables()
            .iter()
            .filter(|table| table.enable_mcp && table.crud_api_path.is_some())
            .collect();
        records.sort_by_key(|table| listed_order::place_of(table.table_name));
        for tool in records
            .iter()
            .flat_map(|table| crate::record_tools::record_tools_of(table))
        {
            push_unique(tool);
        }
        // A `list_` and a `count_` tool each, which read the model's analytics route as the
        // caller.
        let mut telemetry: Vec<&ChTableDescriptor> = ch_tables()
            .iter()
            .filter(|table| table.enable_mcp && table.crud_api_path.is_some())
            .collect();
        telemetry.sort_by_key(|table| listed_order::place_of(table.table_name));
        for tool in telemetry
            .iter()
            .flat_map(|table| crate::telemetry_tools::telemetry_tools_of(table))
        {
            push_unique(tool);
        }
        for tool in build_curated_static_tools() {
            push_unique(tool);
        }
        let mut not_offered: BTreeMap<String, WaitsOn> = RETIRED_LEGACY_TOOL_ALIASES
            .iter()
            .map(|name| ((*name).to_string(), waits_on(name)))
            .collect();
        // A tool this server offers is never also said to be missing.
        not_offered.retain(|name, _| !by_name.contains_key(name));

        Self {
            listed: tools
                .iter()
                .map(|tool| tool.to_mcp_wire_json().to_string())
                .collect(),
            tools,
            by_name,
            not_offered,
            #[cfg(any(test, feature = "testkit"))]
            pg_mcp_table_count: records.len(),
            #[cfg(any(test, feature = "testkit"))]
            ch_mcp_table_count: telemetry.len(),
        }
    }

    /// Why this server does not offer `name` yet, and where that is tracked, when it is one of
    /// OneUptime's MCP tools that this server does not offer yet (#14465).
    pub fn not_offered_yet(&self, name: &str) -> Option<WaitsOn> {
        self.not_offered.get(name).copied()
    }

    /// The names of OneUptime's MCP tools that this server does not offer yet, sorted.
    #[cfg(any(test, feature = "testkit"))]
    pub fn tools_not_offered_yet(&self) -> Vec<&str> {
        self.not_offered.keys().map(String::as_str).collect()
    }

    /// Total number of tools registered in the full catalog.
    pub fn total_tool_count(&self) -> usize {
        self.tools.len()
    }

    /// Number of `@EnableMCP` Postgres tables compiled from `ou-schema-ir`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn pg_mcp_table_count(&self) -> usize {
        self.pg_mcp_table_count
    }

    /// Number of `@EnableMCP` ClickHouse tables compiled from `ou-schema-ir`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn ch_mcp_table_count(&self) -> usize {
        self.ch_mcp_table_count
    }

    /// The tool of this name, or of a name the first releases with this server gave it.
    pub fn find_tool(&self, name: &str) -> Option<&McpToolDescriptor> {
        let index = self.by_name.get(name_now(name))?;
        self.tools.get(*index)
    }

    /// The tools a request is offered in `tools/list` and `GET /mcp/tools`, as Node's
    /// `resolveRequestTools` picks them from those the write policy leaves: the toolsets it
    /// named, or the curated `core` profile when it named none. Who is asking does not change
    /// the list; a call is refused when it is made.
    ///
    /// Node lists every tool when it has 60 or fewer altogether; a catalog built from the
    /// schema has hundreds, so that branch is not carried here.
    pub fn list_tools(
        &self,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> Vec<&McpToolDescriptor> {
        let listed = self.listed(explicit_toolsets, policy).into_iter();
        listed.map(|(tool, _)| tool).collect()
    }

    /// What `tools/list` answers a request with, as JSON.
    pub(crate) fn tool_list_json(
        &self,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> String {
        let listed = self.listed(explicit_toolsets, policy).into_iter();
        let listed: Vec<&str> = listed.map(|(_, entry)| entry).collect();
        format!(r#"{{"tools":[{}]}}"#, listed.join(","))
    }

    /// The tools of [`Self::list_tools`], each with its entry in the list.
    fn listed(
        &self,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> Vec<(&McpToolDescriptor, &str)> {
        let asked_for = explicit_toolsets.unwrap_or(&["core"]);
        self.tools
            .iter()
            .zip(self.listed.iter().map(String::as_str))
            .filter(|(tool, _)| policy.allows_tool(tool))
            .filter(|(tool, _)| asked_for.iter().any(|set| toolsets::holds(set, tool)))
            .collect()
    }

    /// The tools a request may call: those of the toolsets it named, or every one the write
    /// policy leaves.
    pub(crate) fn callable_tools(
        &self,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> Vec<&McpToolDescriptor> {
        self.list_tools(explicit_toolsets.or(Some(&["all"])), policy)
    }

    /// The tool a `tools/call` names, when the request may call it: one the write policy leaves
    /// and - when the request named toolsets - in one of them. With no toolsets named, every
    /// tool the policy leaves may be called by name, though only `core` is listed.
    ///
    /// Refused as Node's `resolveUnavailableTool` refuses one: a tool the policy took off is
    /// said to be off, one in toolsets the request did not name says which, and a name that
    /// is no tool's is said to be unknown. One of OneUptime's tools that this server does not
    /// offer yet is said to be so (#14465).
    pub fn resolve_callable_tool(
        &self,
        name: &str,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> Result<&McpToolDescriptor, ToolCallRefusal> {
        let in_toolsets = |tool: &McpToolDescriptor| {
            explicit_toolsets.is_none_or(|ts| ts.iter().any(|set| toolsets::holds(set, tool)))
        };
        match self.find_tool(name) {
            Some(tool) if !policy.allows_tool(tool) => Err(ToolCallRefusal::TurnedOff(policy)),
            Some(tool) if in_toolsets(tool) => Ok(tool),
            Some(tool) => Err(ToolCallRefusal::NotInToolsets {
                name: name.to_string(),
                toolsets: toolsets::toolsets_of(tool),
            }),
            None => {
                if let Some(waits_on) = self.not_offered_yet(name) {
                    return Err(ToolCallRefusal::NotOfferedYet {
                        name: name.to_string(),
                        waits_on,
                    });
                }
                Err(ToolCallRefusal::Unknown {
                    name: name.to_string(),
                    suggestions: Vec::new(),
                })
            }
        }
    }

    /// The names closest to `name`, which is no tool's, of the tools a request may call: what
    /// [`ToolCallRefusal::Unknown`] suggests.
    pub(crate) fn closest_tools(
        &self,
        name: &str,
        explicit_toolsets: Option<&[&str]>,
        policy: WritePolicy,
    ) -> Vec<String> {
        let callable: Vec<&str> = self
            .callable_tools(explicit_toolsets, policy)
            .into_iter()
            .map(|t| t.name.as_str())
            .collect();
        find_closest_tool_names(name, &callable, 5)
    }

    /// The toolsets other than `core` and `all` that hold `tool`, the one to ask for first
    /// (`getToolsetsForTool`).
    pub fn domain_toolsets_of(&self, tool: &McpToolDescriptor) -> Vec<&'static str> {
        toolsets::subjects_of(tool)
    }
}

/// A tool that reads.
pub(crate) fn static_tool(
    name: &str,
    title: &str,
    description: &str,
    access: McpToolAccess,
    input_schema: Value,
) -> McpToolDescriptor {
    McpToolDescriptor {
        name: name.to_string(),
        description: description.to_string(),
        input_schema,
        annotations: ToolAnnotations::reads(title.to_string()),
        access,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        is_analytics: false,
    }
}

/// The hand-written tools, in the order Node listed them.
fn build_curated_static_tools() -> Vec<McpToolDescriptor> {
    let call_read_tool = static_tool(
        CALL_READ_TOOL_NAME,
        "Call Read-Only Tool",
        "Call any project read-only tool outside core (get_*, list_*, count_*, get_data_table_freshness, get_data_table_lineage, query_data_security_proposals, draft_data_security_rule). Discover names with oneuptime_list_resources and fields with oneuptime_describe_resource. Refuses writes.",
        McpToolAccess::Read,
        json!({
            "type": "object",
            "properties": {
                "tool": {
                    "type": "string",
                    "description": "Read-only tool name, such as list_security_events, get_data_table_lineage, or get_runbook.",
                },
                "arguments": {
                    "type": "object",
                    "description": "Arguments for the target tool.",
                    "additionalProperties": true,
                },
            },
            "required": ["tool"],
            "additionalProperties": false,
        }),
    );
    crate::workflow_tools::workflow_tool_descriptors()
        .into_iter()
        .chain(crate::data_table_tools::data_table_tool_descriptors())
        .chain([crate::whoami::whoami_tool_descriptor()])
        .chain(crate::setup_health_tool::setup_health_tool_descriptors())
        .chain([
            call_read_tool,
            crate::workflow_tools::move_in_list_tool_descriptor(),
        ])
        .chain(crate::setup_tools::setup_tool_descriptors())
        .chain(crate::data_security_tools::data_security_tool_descriptors())
        .chain(crate::toolbox::descriptors())
        .chain(crate::closed_loop_tools::closed_loop_tool_descriptors())
        .chain(crate::helper_tools::helper_tool_descriptors())
        .chain(crate::docs_tools::docs_tool_descriptors())
        .chain(crate::public_status_page_tools::public_status_page_tool_descriptors())
        .collect()
}

/// `oneuptime_call_read_tool` (`CALL_READ_TOOL_NAME`): runs a read-only tool outside the
/// toolsets a client listed.
pub const CALL_READ_TOOL_NAME: &str = "oneuptime_call_read_tool";
