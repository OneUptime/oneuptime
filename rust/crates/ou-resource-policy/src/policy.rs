//! The resource command policy (Node's `ResourceCommandPolicy.ts`): the ONE entry point every
//! caller uses to decide what a command for an infrastructure resource may do.
//!
//! It tokenizes (never a shell), checks that the command starts with one of the resource type's
//! programs, dispatches the argv to that type's tool policy, and wraps the answer in the shared
//! rules: the auto-execution ladder, the allowlist, and the agent's write scope (read-only unless
//! `ONEUPTIME_AI_ALLOW_WRITES=true`, only `ONEUPTIME_AI_WRITE_TARGETS`, never the agent's own
//! protected targets).

use crate::ceph::CEPH_COMMAND_POLICY;
use crate::cloud::{
    AWS_CLOUD_COMMAND_POLICY, AZURE_CLOUD_COMMAND_POLICY, GCP_CLOUD_COMMAND_POLICY,
};
use crate::core::{
    allowlist_pattern_matches, apply_auto_execution_ladder, denied_result,
    get_privilege_escalation_refusal, glob_matches_target, js_trim, tokenize_resource_command,
    utf16_len, utf16_prefix, ResourceAutoExecutionVerdict, ResourceCommandPolicyResult,
    ALLOWLIST_WILDCARD_TOKEN, MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS,
};
use crate::database::DATABASE_COMMAND_POLICY;
use crate::docker_engine::DOCKER_ENGINE_COMMAND_POLICY;
use crate::docker_swarm::DOCKER_SWARM_COMMAND_POLICY;
use crate::govc::GOVC_COMMAND_POLICY;
use crate::host::HOST_COMMAND_POLICY;
use crate::openstack::OPENSTACK_COMMAND_POLICY;
use crate::proxmox::PROXMOX_COMMAND_POLICY;
use crate::types::{
    AiResourceType, ResourceCommandTier, RESOURCE_AI_ALLOW_WRITES_ENV,
    RESOURCE_AI_WRITE_TARGETS_ENV,
};
use crate::xcp_ng::XCP_NG_COMMAND_POLICY;
use std::collections::BTreeSet;

/// How many entries a resource's command allowlist holds at most.
pub const RESOURCE_ALLOWLIST_MAX_PATTERNS: usize = 50;

/// How long one allowlist entry is at most.
pub const RESOURCE_ALLOWLIST_MAX_PATTERN_LENGTH: usize = 500;

/// Values a `*` in an allowlist entry is tried as, when deciding whether the entry could ever
/// pre-approve a change: two names, two large numbers and two small ones, plus the tool's own.
const GENERIC_WILDCARD_STAND_INS: &[&str] =
    &["placeholder-1", "placeholder-2", "1000", "1001", "1", "2"];

/// How many combinations of stand-ins an entry is tried with at most.
const MAX_WILDCARD_COMBINATIONS: usize = 4096;

/// One tool's policy: docker (engine or swarm), pvesh, govc, ceph, the db catalog, the cloud
/// catalog, the host CLIs (`ResourceToolPolicy`). The dispatcher picks it from the resource type
/// and has already checked argv[0] against the type's programs.
pub trait ResourceToolPolicy: Sync {
    /// `docker-engine`, `docker-swarm`, `pvesh`, `govc`, `ceph`, `db`, `cloud-aws`, `host`.
    fn name(&self) -> &'static str;
    /// The programs it reads.
    fn programs(&self) -> &'static [&'static str];
    /// Markdown bullets naming the read commands it allows, for the investigation tool.
    fn read_command_guide(&self) -> String;
    /// Markdown bullets naming the changes it allows and their tiers, for the remediation tools.
    fn write_command_guide(&self) -> String;
    /// Words its grammar accepts where an allowlist entry has a `*`, besides the generic ones.
    fn allowlist_stand_ins(&self) -> &'static [&'static str] {
        &[]
    }
    /// Whether a protected entry names this target in a way the dispatcher's own comparison
    /// cannot see; asked on top of it, so it can only protect more. `None`: no such reading.
    fn is_protected_target(&self, _target: &str, _protected_target: &str) -> Option<bool> {
        None
    }
    /// What a refusal for a protected target says after naming it, for a tool whose list is the
    /// operator's own.
    fn protected_target_note(&self) -> Option<&'static str> {
        None
    }
    /// Whether this target is inside these write targets in a way the dispatcher's glob cannot
    /// see; asked on top of it.
    fn is_target_in_write_scope(&self, _target: &str, _write_targets: &[String]) -> bool {
        false
    }
    /// Why an entry of the agent's write or protected targets means nothing to this tool.
    fn describe_target_entry_problem(&self, _entry: &str) -> Option<String> {
        None
    }
    /// Whether an allowlist entry for a change that always asks a person is refused on save.
    fn refuses_always_asking_allowlist_entries(&self) -> bool {
        false
    }
    /// The tier of an argv that includes the program. Total and fail closed: anything the tool
    /// does not recognise is Denied.
    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult;
}

/// The tool policy that answers for a resource type.
///
/// Every variant of [`AiResourceType`] has a ported command policy.
pub fn tool_policy(resource_type: AiResourceType) -> &'static dyn ResourceToolPolicy {
    match resource_type {
        AiResourceType::Host => &HOST_COMMAND_POLICY,
        AiResourceType::DockerHost | AiResourceType::PodmanHost => &DOCKER_ENGINE_COMMAND_POLICY,
        AiResourceType::DockerSwarmCluster => &DOCKER_SWARM_COMMAND_POLICY,
        AiResourceType::ProxmoxCluster => &PROXMOX_COMMAND_POLICY,
        AiResourceType::VMwareVCenter => &GOVC_COMMAND_POLICY,
        AiResourceType::CephCluster => &CEPH_COMMAND_POLICY,
        AiResourceType::AwsAccount => &AWS_CLOUD_COMMAND_POLICY,
        AiResourceType::AzureSubscription => &AZURE_CLOUD_COMMAND_POLICY,
        AiResourceType::GoogleCloudProject => &GCP_CLOUD_COMMAND_POLICY,
        AiResourceType::XcpNgPool => &XCP_NG_COMMAND_POLICY,
        AiResourceType::DatabaseServer => &DATABASE_COMMAND_POLICY,
        AiResourceType::OpenStackCloud => &OPENSTACK_COMMAND_POLICY,
    }
}

/// Whether this build carries Node's tool policy for the type (always `true`, since every
/// [`AiResourceType`] now has a ported policy).
pub fn has_tool_policy(_resource_type: AiResourceType) -> bool {
    true
}

/// Does this target name a protected one (the dispatcher's own comparison)? Over-matching is
/// the safe direction: case-insensitive, a leading `/` ignored (docker prints container names
/// as `/name`), `*` honoured in the protected entry, and a hex word read as the id PREFIX docker
/// would resolve it as (`3f2a` names the protected container `3f2a9c...`).
pub fn is_protected_target(target: &str, protected_target: &str) -> bool {
    let fold = |raw: &str| js_trim(raw).trim_start_matches('/').to_lowercase();
    let left = fold(target);
    let right = fold(protected_target);
    if left.is_empty() || right.is_empty() {
        return false;
    }
    if left == right || glob_matches_target(&right, &left) {
        return true;
    }
    let is_hex = |word: &str| {
        word.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    is_hex(&left) && right.len() >= 12 && is_hex(&right) && right.starts_with(&left)
}

/// Tokenize (never a shell), then evaluate the argv (`evaluateCommand`).
pub fn evaluate_command(
    resource_type: AiResourceType,
    command: &str,
) -> ResourceCommandPolicyResult {
    match tokenize_resource_command(command) {
        Ok(argv) => evaluate_argv(resource_type, &argv),
        Err(reason) => ResourceCommandPolicyResult {
            tier: ResourceCommandTier::Denied,
            reason,
            program: String::new(),
            args: Vec::new(),
            verb: String::new(),
            display_command: utf16_prefix(js_trim(command), 200).to_string(),
            targets: Vec::new(),
            requires_human: false,
        },
    }
}

/// The evaluation proper, on an argv that includes the program (`evaluateArgv`). The agent calls
/// this on the argv it received, so its verdict never depends on re-tokenizing a string the same
/// way the server did. Fails closed on anything malformed before a tool policy sees it.
pub fn evaluate_argv(
    resource_type: AiResourceType,
    argv: &[String],
) -> ResourceCommandPolicyResult {
    let Some(program) = argv.first() else {
        return denied_result(&[], "Empty command.");
    };
    if argv.len() > MAX_RESOURCE_COMMAND_TOKENS {
        return denied_result(
            argv,
            format!("A command may have at most {MAX_RESOURCE_COMMAND_TOKENS} words."),
        );
    }
    let total_length: usize = argv.iter().map(|word| utf16_len(word)).sum();
    if total_length > MAX_COMMAND_LENGTH_CHARS {
        return denied_result(
            argv,
            format!("Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."),
        );
    }
    if argv
        .iter()
        .any(|word| word.contains('\n') || word.contains('\r') || word.contains('\0'))
    {
        return denied_result(
            argv,
            "A command must be a single line: no word may hold a newline or a NUL character.",
        );
    }
    if let Some(refusal) = get_privilege_escalation_refusal(program) {
        return denied_result(argv, refusal);
    }
    let info = resource_type.info();
    if !info.programs.contains(&program.as_str()) {
        let program_list = info
            .programs
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ");
        return denied_result(
            argv,
            format!(
                "\"{program}\" is not a program the {} runs: a command for this {} starts with {program_list}{}",
                info.agent_display_name,
                info.sentence_name,
                if program.contains('/') {
                    " (write the program name without a path)"
                } else {
                    ""
                }
            ),
        );
    }
    let tool = tool_policy(resource_type);
    if !tool.programs().contains(&program.as_str()) {
        return denied_result(
            argv,
            format!(
                "the {} command policy does not cover \"{program}\"",
                tool.name()
            ),
        );
    }
    sanitize_tool_result(argv, tool.evaluate_argv(argv))
}

/// A tool policy's answer, checked before anyone acts on it (`sanitizeToolResult`): the program
/// is always argv[0] (the dispatcher checked it against the type's programs, and a job's payload
/// is built from this result), and a blank reason or display is filled in.
fn sanitize_tool_result(
    argv: &[String],
    mut result: ResourceCommandPolicyResult,
) -> ResourceCommandPolicyResult {
    if result.reason.is_empty() {
        result.reason = "no reason was given".to_string();
    }
    result.program = argv.first().cloned().unwrap_or_default();
    if result.display_command.is_empty() {
        result.display_command = denied_result(argv, "").display_command;
    }
    result
}

/// Whether the command changes nothing (`isReadOnly`).
pub fn is_read_only(resource_type: AiResourceType, command: &str) -> bool {
    evaluate_command(resource_type, command).tier == ResourceCommandTier::Read
}

/// The remediation verdict for one command under a resource's settings
/// (`evaluateForAutoExecution`). The allowlist is consulted only for a RiskyWrite.
pub fn evaluate_for_auto_execution(
    resource_type: AiResourceType,
    command: &str,
    allowlist_patterns: &[String],
    bypass_approval: bool,
) -> ResourceAutoExecutionVerdict {
    let result = evaluate_command(resource_type, command);
    let allowlist_matched = result.tier == ResourceCommandTier::RiskyWrite
        && !result.requires_human
        && matches_allowlist(resource_type, command, allowlist_patterns);
    apply_auto_execution_ladder(&result, allowlist_matched, bypass_approval)
}

/// Whether any of the resource's allowlist entries names this command, word by word
/// (`matchesAllowlist`). Only the first [`RESOURCE_ALLOWLIST_MAX_PATTERNS`] entries are read, and
/// an entry [`describe_allowlist_pattern_problem`] refuses is skipped.
pub fn matches_allowlist(
    resource_type: AiResourceType,
    command: &str,
    patterns: &[String],
) -> bool {
    let Ok(argv) = tokenize_resource_command(command) else {
        return false;
    };
    patterns
        .iter()
        .take(RESOURCE_ALLOWLIST_MAX_PATTERNS)
        .filter(|pattern| describe_allowlist_pattern_problem(resource_type, pattern).is_none())
        .any(|pattern| {
            tokenize_resource_command(pattern)
                .is_ok_and(|pattern_argv| allowlist_pattern_matches(&pattern_argv, &argv))
        })
}

/// Why an allowlist entry can never pre-approve anything, in words for the person typing it - or
/// `None` when it is valid (`describeAllowlistPatternProblem`).
pub fn describe_allowlist_pattern_problem(
    resource_type: AiResourceType,
    pattern: &str,
) -> Option<String> {
    if js_trim(pattern).is_empty() {
        return Some("An allowlist entry cannot be blank.".to_string());
    }
    if utf16_len(pattern) > RESOURCE_ALLOWLIST_MAX_PATTERN_LENGTH {
        return Some(format!(
            "An allowlist entry can be at most {RESOURCE_ALLOWLIST_MAX_PATTERN_LENGTH} characters long."
        ));
    }
    let shown = js_trim(pattern);
    let info = resource_type.info();
    let tool = tool_policy(resource_type);
    let argv = match tokenize_resource_command(pattern) {
        Ok(argv) => argv,
        Err(problem) => {
            return Some(format!(
                "\"{shown}\" cannot be read as one command: {problem}"
            ))
        }
    };
    let program = argv.first().map(String::as_str).unwrap_or_default();
    if !info.programs.contains(&program) {
        return Some(format!(
            "\"{shown}\" does not start with a program the {} runs ({}), so it can never match one of its commands.",
            info.agent_display_name,
            info.programs.join(", ")
        ));
    }
    if argv.len() < 3 {
        return Some(format!(
            "\"{shown}\" has fewer than two words after \"{program}\", so it can never name a change to pre-approve. Write out the full command, with a * for each word that may vary."
        ));
    }
    if argv.get(1).map(String::as_str) == Some(ALLOWLIST_WILDCARD_TOKEN) {
        return Some(format!(
            "\"{shown}\" has a * where the command goes (right after \"{program}\"). A * stands for exactly one word, and that word decides what kind of change runs, so write it out."
        ));
    }
    let results = evaluate_with_stand_ins(resource_type, &argv);
    if results.iter().any(|result| result.tier.is_write()) {
        let always_asking = if tool.refuses_always_asking_allowlist_entries() {
            results
                .iter()
                .find(|result| result.tier.is_write() && result.requires_human)
        } else {
            None
        };
        return always_asking.map(|result| {
            format!(
                "\"{shown}\" {}. An allowlist entry pre-approves nothing here.",
                result.reason
            )
        });
    }
    if let Some(read) = results
        .iter()
        .find(|result| result.tier == ResourceCommandTier::Read)
    {
        return Some(format!(
            "\"{shown}\" is a read-only command ({}). Reads never need approval, so an allowlist entry for one pre-approves nothing.",
            read.reason
        ));
    }
    Some(format!(
        "\"{shown}\" can never match a command that runs: {}.",
        results
            .first()
            .map_or("the command policy refuses it", |result| result
                .reason
                .as_str())
    ))
}

/// Every problem with a whole allowlist, or `None` when it is valid
/// (`describeAllowlistProblems`).
pub fn describe_allowlist_problems(
    resource_type: AiResourceType,
    patterns: &[String],
) -> Option<String> {
    if patterns.len() > RESOURCE_ALLOWLIST_MAX_PATTERNS {
        return Some(format!(
            "An allowlist can hold at most {RESOURCE_ALLOWLIST_MAX_PATTERNS} entries (this one has {}).",
            patterns.len()
        ));
    }
    patterns
        .iter()
        .find_map(|pattern| describe_allowlist_pattern_problem(resource_type, pattern))
}

/// Does this allowlist entry pre-approve changes to objects it does not name
/// (`isBroadAllowlistPattern`)? True when a `*` stands for a target of the change.
pub fn is_broad_allowlist_pattern(resource_type: AiResourceType, pattern: &str) -> bool {
    if describe_allowlist_pattern_problem(resource_type, pattern).is_some() {
        return false;
    }
    let Ok(argv) = tokenize_resource_command(pattern) else {
        return false;
    };
    if !argv.iter().any(|word| word == ALLOWLIST_WILDCARD_TOKEN) {
        return false;
    }
    let mut target_sets: BTreeSet<Vec<String>> = BTreeSet::new();
    for result in evaluate_with_stand_ins(resource_type, &argv) {
        if !result.tier.is_write() {
            continue;
        }
        let mut targets = result.targets.clone();
        targets.sort();
        target_sets.insert(targets);
        if target_sets.len() > 1 {
            return true;
        }
    }
    false
}

/// The entry's argv evaluated with its `*`s replaced by every combination of stand-ins, up to
/// [`MAX_WILDCARD_COMBINATIONS`].
fn evaluate_with_stand_ins(
    resource_type: AiResourceType,
    argv: &[String],
) -> Vec<ResourceCommandPolicyResult> {
    let positions: Vec<usize> = argv
        .iter()
        .enumerate()
        .filter(|(_, word)| *word == ALLOWLIST_WILDCARD_TOKEN)
        .map(|(index, _)| index)
        .collect();
    if positions.is_empty() {
        return vec![evaluate_argv(resource_type, argv)];
    }
    let tool_stand_ins = tool_policy(resource_type).allowlist_stand_ins();
    let mut candidates: Vec<&str> = Vec::new();
    for word in GENERIC_WILDCARD_STAND_INS.iter().chain(tool_stand_ins) {
        if *word != ALLOWLIST_WILDCARD_TOKEN && !candidates.contains(word) {
            candidates.push(word);
        }
    }
    let mut results = Vec::new();
    let mut counters = vec![0usize; positions.len()];
    while results.len() < MAX_WILDCARD_COMBINATIONS {
        let mut concrete = argv.to_vec();
        for (index, position) in positions.iter().enumerate() {
            if let Some(slot) = concrete.get_mut(*position) {
                *slot = counters
                    .get(index)
                    .and_then(|counter| candidates.get(*counter))
                    .map(|word| (*word).to_string())
                    .unwrap_or_default();
            }
        }
        results.push(evaluate_argv(resource_type, &concrete));
        let mut carry = counters.len();
        let mut done = true;
        while carry > 0 {
            carry -= 1;
            if let Some(counter) = counters.get_mut(carry) {
                *counter += 1;
                if *counter < candidates.len() {
                    done = false;
                    break;
                }
                *counter = 0;
            }
        }
        if done {
            break;
        }
    }
    results
}

/// Where the agent's own posture stops a write, or `None` when it may run
/// (`getWriteScopeRefusal`):
/// - a read is never refused here;
/// - a Denied command is refused (it never runs anywhere);
/// - an agent without `ONEUPTIME_AI_ALLOW_WRITES=true` runs no write;
/// - a write never touches one of the agent's protected targets;
/// - with `ONEUPTIME_AI_WRITE_TARGETS` set, every target must match one of its globs, and a
///   write that names no target is refused.
pub fn get_write_scope_refusal(
    result: &ResourceCommandPolicyResult,
    allow_writes: bool,
    write_targets: &[String],
    protected_targets: &[String],
    resource_type: AiResourceType,
) -> Option<String> {
    if result.tier == ResourceCommandTier::Read {
        return None;
    }
    let info = resource_type.info();
    let agent_name = info.agent_display_name;
    let shown = if result.display_command.is_empty() {
        "this command"
    } else {
        result.display_command.as_str()
    };
    if !result.tier.is_write() {
        return Some(format!(
            "\"{shown}\" is denied by the command policy ({}), so it never runs.",
            result.reason
        ));
    }
    if !allow_writes {
        return Some(format!(
            "The {agent_name} for this {} is read-only, so it refuses every change, including \"{shown}\". To let OneUptime AI change it, set {RESOURCE_AI_ALLOW_WRITES_ENV}=true on the agent and restart it.",
            info.sentence_name
        ));
    }
    let targets: Vec<&String> = result
        .targets
        .iter()
        .filter(|target| !js_trim(target).is_empty())
        .collect();
    let protected: Vec<&String> = protected_targets
        .iter()
        .filter(|entry| !js_trim(entry).is_empty())
        .collect();
    let tool = tool_policy(resource_type);
    for target in &targets {
        let hit = protected.iter().find(|entry| {
            is_protected_target(target, entry)
                || tool.is_protected_target(target, entry).unwrap_or(false)
        });
        if let Some(entry) = hit {
            let note = tool.protected_target_note().map_or_else(
                || ": OneUptime AI never changes the agent itself or what it runs in.".to_string(),
                |note| format!(". {note}"),
            );
            return Some(format!(
                "\"{shown}\" would change {target}, which the {agent_name} protects ({entry}){note}"
            ));
        }
    }
    let scope: Vec<String> = write_targets
        .iter()
        .map(|entry| js_trim(entry).to_string())
        .filter(|entry| !entry.is_empty())
        .collect();
    if scope.is_empty() {
        return None;
    }
    let allowed = format!("{RESOURCE_AI_WRITE_TARGETS_ENV}={}", scope.join(","));
    if targets.is_empty() {
        return Some(format!(
            "\"{shown}\" does not name the objects it changes, and the {agent_name} only changes the targets its {allowed} allows. Leave this change to a human, or clear {RESOURCE_AI_WRITE_TARGETS_ENV} on the agent."
        ));
    }
    for target in targets {
        let in_scope = scope.iter().any(|glob| glob_matches_target(glob, target))
            || tool.is_target_in_write_scope(target, &scope);
        if !in_scope {
            return Some(format!(
                "\"{shown}\" would change {target}, which is outside the targets the {agent_name} may change ({allowed}). Add it to {RESOURCE_AI_WRITE_TARGETS_ENV} on the agent and restart it, or leave this change to a human."
            ));
        }
    }
    None
}

/// The tool's read-command cheat-sheet, for the investigation tool's description.
pub fn get_read_command_guide(resource_type: AiResourceType) -> String {
    tool_policy(resource_type).read_command_guide()
}

/// The tool's write-command cheat-sheet, for the remediation tools' descriptions.
pub fn get_write_command_guide(resource_type: AiResourceType) -> String {
    tool_policy(resource_type).write_command_guide()
}

/// Why an entry of the agent's write or protected targets means nothing to this type's tool, or
/// `None` (`describeTargetEntryProblem`).
pub fn describe_target_entry_problem(resource_type: AiResourceType, entry: &str) -> Option<String> {
    tool_policy(resource_type).describe_target_entry_problem(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::MAX_RESOURCE_COMMAND_TOKENS;

    #[test]
    fn every_resource_type_has_total_policy_and_command_guides() {
        for resource_type in AiResourceType::ALL {
            assert!(has_tool_policy(resource_type));
            let policy = tool_policy(resource_type);
            assert!(!policy.name().is_empty());
            assert!(!policy.programs().is_empty());
            let read_guide = get_read_command_guide(resource_type);
            let write_guide = get_write_command_guide(resource_type);
            assert!(!read_guide.is_empty(), "{resource_type:?}");
            assert!(!write_guide.is_empty(), "{resource_type:?}");
            let _ = describe_target_entry_problem(resource_type, "invalid::entry");
        }
    }

    #[test]
    fn evaluate_argv_guards_malformed_inputs_and_protects_targets() {
        assert_eq!(
            evaluate_argv(AiResourceType::Host, &[]).tier,
            ResourceCommandTier::Denied
        );
        let too_many: Vec<String> = (0..=MAX_RESOURCE_COMMAND_TOKENS)
            .map(|i| format!("w{i}"))
            .collect();
        assert_eq!(
            evaluate_argv(AiResourceType::Host, &too_many).tier,
            ResourceCommandTier::Denied
        );
        let too_long = vec!["uptime".to_string(), "a".repeat(MAX_COMMAND_LENGTH_CHARS)];
        assert_eq!(
            evaluate_argv(AiResourceType::Host, &too_long).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            evaluate_argv(AiResourceType::Host, &["uptime\n".to_string()]).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            evaluate_argv(
                AiResourceType::Host,
                &["sudo".to_string(), "uptime".to_string()]
            )
            .tier,
            ResourceCommandTier::Denied
        );
        let with_path = evaluate_argv(AiResourceType::Host, &["/usr/bin/uptime".to_string()]);
        assert_eq!(with_path.tier, ResourceCommandTier::Denied);
        assert!(with_path.reason.contains("without a path"));
        assert!(is_read_only(AiResourceType::Host, "uptime"));
        assert!(!is_read_only(
            AiResourceType::Host,
            "systemctl restart nginx"
        ));
        assert_eq!(
            evaluate_command(AiResourceType::Host, "uptime 'unclosed").tier,
            ResourceCommandTier::Denied
        );

        // Protected target matching including hex prefix & leading slash.
        assert!(is_protected_target("/web-1", "web-1"));
        assert!(is_protected_target("3f2a", "3f2a9c0123456789"));
        assert!(!is_protected_target("", "web-1"));
        assert!(!is_protected_target("web-1", ""));

        // Auto-execution, allowlist matching, broadness & problem checks.
        let verdict = evaluate_for_auto_execution(
            AiResourceType::Host,
            "systemctl stop nginx.service",
            &["systemctl stop *".to_string()],
            false,
        );
        assert_eq!(
            verdict.verdict,
            crate::types::AutoExecutionVerdict::AutoApproved
        );
        assert!(is_broad_allowlist_pattern(
            AiResourceType::Host,
            "systemctl stop *"
        ));
        assert!(!is_broad_allowlist_pattern(
            AiResourceType::Host,
            "systemctl stop nginx.service"
        ));
        assert!(!is_broad_allowlist_pattern(AiResourceType::Host, "   "));
        assert!(describe_allowlist_pattern_problem(AiResourceType::Host, "   ").is_some());
        assert!(describe_allowlist_pattern_problem(
            AiResourceType::Host,
            &"a".repeat(RESOURCE_ALLOWLIST_MAX_PATTERN_LENGTH + 1)
        )
        .is_some());
        assert!(
            describe_allowlist_pattern_problem(AiResourceType::Host, "systemctl 'unclosed")
                .is_some()
        );
        assert!(
            describe_allowlist_pattern_problem(AiResourceType::Host, "unknowncmd foo bar")
                .is_some()
        );
        assert!(
            describe_allowlist_pattern_problem(AiResourceType::Host, "systemctl stop").is_some()
        );
        assert!(
            describe_allowlist_pattern_problem(AiResourceType::Host, "systemctl * nginx").is_some()
        );
        assert!(
            describe_allowlist_pattern_problem(AiResourceType::Host, "systemctl status nginx")
                .is_some()
        );
        assert!(
            describe_allowlist_pattern_problem(AiResourceType::Host, "systemctl bogus nginx")
                .is_some()
        );
        let too_many_patterns: Vec<String> = (0..=RESOURCE_ALLOWLIST_MAX_PATTERNS)
            .map(|i| format!("systemctl stop app-{i}"))
            .collect();
        assert!(describe_allowlist_problems(AiResourceType::Host, &too_many_patterns).is_some());
        assert!(!matches_allowlist(
            AiResourceType::Host,
            "systemctl 'unclosed",
            &["systemctl stop *".to_string()]
        ));

        // Write scope refusals: read ok, denied refused, read-only agent refused, protected refused,
        // out-of-scope refused, in-scope ok.
        let read_res = evaluate_command(AiResourceType::Host, "uptime");
        assert_eq!(
            get_write_scope_refusal(&read_res, false, &[], &[], AiResourceType::Host),
            None
        );
        let denied_res = evaluate_command(AiResourceType::Host, "rm -rf /");
        assert!(
            get_write_scope_refusal(&denied_res, true, &[], &[], AiResourceType::Host).is_some()
        );
        let write_res = evaluate_command(AiResourceType::Host, "systemctl restart nginx.service");
        assert!(
            get_write_scope_refusal(&write_res, false, &[], &[], AiResourceType::Host).is_some()
        );
        assert!(get_write_scope_refusal(
            &write_res,
            true,
            &[],
            &["nginx.service".to_string()],
            AiResourceType::Host
        )
        .is_some());
        assert!(get_write_scope_refusal(
            &write_res,
            true,
            &["redis.service".to_string()],
            &[],
            AiResourceType::Host
        )
        .is_some());
        assert_eq!(
            get_write_scope_refusal(
                &write_res,
                true,
                &["nginx.*".to_string()],
                &[],
                AiResourceType::Host
            ),
            None
        );
        let untargeted = ResourceCommandPolicyResult {
            tier: ResourceCommandTier::SafeWrite,
            reason: "write".to_string(),
            program: "systemctl".to_string(),
            args: vec![],
            verb: "daemon-reload".to_string(),
            display_command: String::new(),
            targets: vec![],
            requires_human: false,
        };
        assert!(get_write_scope_refusal(
            &untargeted,
            true,
            &["nginx.*".to_string()],
            &[],
            AiResourceType::Host
        )
        .is_some());
        let blank_sanitized = sanitize_tool_result(
            &["uptime".to_string()],
            ResourceCommandPolicyResult {
                tier: ResourceCommandTier::Read,
                reason: String::new(),
                program: String::new(),
                args: vec![],
                verb: String::new(),
                display_command: String::new(),
                targets: vec![],
                requires_human: false,
            },
        );
        assert_eq!(blank_sanitized.reason, "no reason was given");
        assert_eq!(blank_sanitized.program, "uptime");

        // describe_allowlist_problems iterates through patterns and rejects invalid entries.
        assert_eq!(
            describe_allowlist_problems(
                AiResourceType::Host,
                &["systemctl stop nginx.service".to_string()]
            ),
            None
        );
        assert!(describe_allowlist_problems(
            AiResourceType::Host,
            &[
                "systemctl stop nginx.service".to_string(),
                "rm -rf /".to_string()
            ]
        )
        .is_some());
        assert!(!is_broad_allowlist_pattern(
            AiResourceType::Host,
            "rm -rf /"
        ));

        // Default is_protected_target returns None; tool-specific protected target hook fires.
        assert_eq!(
            tool_policy(AiResourceType::Host).is_protected_target("nginx", "nginx"),
            None
        );
        let govc_write = evaluate_command(
            AiResourceType::VMwareVCenter,
            "govc vm.power -on /DC/vm/prod/Web-01",
        );
        assert!(get_write_scope_refusal(
            &govc_write,
            true,
            &[],
            &["web-*".to_string()],
            AiResourceType::VMwareVCenter,
        )
        .is_some());
        assert_eq!(
            evaluate_command(AiResourceType::Host, "").tier,
            ResourceCommandTier::Denied
        );
        let too_many_words = vec!["uptime"; MAX_RESOURCE_COMMAND_TOKENS + 1].join(" ");
        assert_eq!(
            evaluate_command(AiResourceType::Host, &too_many_words).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            evaluate_command(AiResourceType::Host, "docker ps").tier,
            ResourceCommandTier::Denied
        );
    }
}
