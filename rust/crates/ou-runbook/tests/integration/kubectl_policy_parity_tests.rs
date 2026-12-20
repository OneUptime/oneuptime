//! The Runner's kubectl policy and write scope against Node's
//! (`packages/Common/Utils/AiRemediation/KubectlPolicy.ts`,
//! `KubectlWriteScope.ts`): every argv in the fixtures was run through
//! Node's own code, by Node's `Kubectl*` test suites, and the fixtures hold
//! what it answered.

use ou_runbook::kubectl_policy::{evaluate_args, render_display_command};
use ou_runbook::kubectl_write_scope::{
    get_cluster_scoped_kind, get_flag_arity, get_refusal, resolve_namespaces, resolve_targets,
    KubectlFlagArity, KubectlWriteScopeInput,
};
use ou_runbook::{
    evaluate_kubectl_argv, KubectlCommandTier, KubectlPolicyResult, KubectlPosture, RunnerJobOrigin,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(text)
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn tier_name(tier: KubectlCommandTier) -> &'static str {
    tier.as_str()
}

fn tier_named(name: &str) -> KubectlCommandTier {
    match name {
        "Read" => KubectlCommandTier::Read,
        "SafeWrite" => KubectlCommandTier::SafeWrite,
        "RiskyWrite" => KubectlCommandTier::RiskyWrite,
        _ => KubectlCommandTier::Denied,
    }
}

/// A policy result as the fixture spells Node's.
fn policy_as_node(result: &KubectlPolicyResult) -> Value {
    let mut node = json!({
        "tier": tier_name(result.tier),
        "reason": result.reason,
        "verb": result.verb,
    });
    if let Some(namespace) = &result.namespace {
        node["namespace"] = json!(namespace);
    }
    if let Some(protected) = &result.protected_namespace {
        node["protectedNamespace"] = json!(protected);
    }
    if result.requires_human {
        node["requiresHuman"] = json!(true);
    }
    node
}

#[test]
fn every_argv_gets_nodes_tier_and_reason() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_policy.json"))?;
    let vectors = fixture["vectors"].as_array().ok_or("no vectors")?;
    assert!(vectors.len() > 600, "{} vectors", vectors.len());
    let mut wrong = Vec::new();
    for vector in vectors {
        let args = strings(&vector["args"]);
        let mut expected = vector.clone();
        if let Some(fields) = expected.as_object_mut() {
            fields.remove("args");
        }
        let actual = policy_as_node(&evaluate_args(&args));
        if actual != expected {
            wrong.push(format!("{args:?}\n  node: {expected}\n  rust: {actual}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        vectors.len(),
        wrong.join("\n")
    );
    Ok(())
}

#[test]
fn every_argv_is_shown_as_node_shows_it() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_policy.json"))?;
    let vectors = fixture["displayCommands"]
        .as_array()
        .ok_or("no display commands")?;
    assert!(!vectors.is_empty());
    for vector in vectors {
        let args = strings(&vector["args"]);
        assert_eq!(
            render_display_command(&args),
            vector["displayCommand"].as_str().unwrap_or_default(),
            "{args:?}"
        );
    }
    Ok(())
}

/// The command a refusal vector judges: the policy's reading of an argv,
/// or one written out (as Node's tests write a command the policy would
/// read otherwise).
fn command_of(vector: &Value) -> KubectlPolicyResult {
    if let Some(args) = vector.get("policyArgs").or_else(|| vector.get("argv")) {
        return evaluate_args(&strings(args));
    }
    let args = strings(&vector["args"]);
    KubectlPolicyResult {
        tier: tier_named(vector["tier"].as_str().unwrap_or_default()),
        reason: String::new(),
        args,
        verb: vector["verb"].as_str().unwrap_or_default().to_string(),
        display_command: vector["displayCommand"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        namespace: None,
        protected_namespace: None,
        requires_human: false,
    }
}

#[test]
fn every_write_is_refused_where_node_refuses_it_in_its_words() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_write_scope.json"))?;
    let vectors = fixture["refusals"].as_array().ok_or("no refusals")?;
    assert!(vectors.len() > 100, "{} vectors", vectors.len());
    let mut wrong = Vec::new();
    for vector in vectors {
        let command = command_of(vector);
        let write_namespaces = strings(&vector["writeNamespaces"]);
        let refusal = get_refusal(&KubectlWriteScopeInput {
            command: &command,
            write_namespaces: &write_namespaces,
            pod_namespace: vector["podNamespace"].as_str(),
            allow_node_operations: vector["allowNodeOperations"].as_bool().unwrap_or_default(),
            uses_credential: vector["usesCredential"].as_bool().unwrap_or_default(),
        });
        let actual = match refusal {
            None => Value::Null,
            Some(refusal) => {
                let mut node = json!({ "code": refusal.code.as_str(), "reason": refusal.reason });
                if let Some(namespace) = refusal.namespace {
                    node["namespace"] = json!(namespace);
                }
                if let Some(source) = refusal.namespace_source {
                    node["namespaceSource"] = json!(source.as_str());
                }
                if !refusal.read_verb.is_empty() {
                    node["readVerb"] = json!(refusal.read_verb);
                }
                if !refusal.policy_verb.is_empty() {
                    node["policyVerb"] = json!(refusal.policy_verb);
                }
                if !refusal.cluster_scoped_kinds.is_empty() {
                    node["clusterScopedKinds"] = json!(refusal.cluster_scoped_kinds);
                }
                node
            }
        };
        if actual != vector["refusal"] {
            wrong.push(format!(
                "{:?}\n  node: {}\n  rust: {actual}",
                command.args, vector["refusal"]
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        vectors.len(),
        wrong.join("\n")
    );
    Ok(())
}

#[test]
fn every_write_changes_the_objects_node_reads_in_it() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_write_scope.json"))?;
    let vectors = fixture["targets"].as_array().ok_or("no targets")?;
    let mut wrong = Vec::new();
    for vector in vectors {
        let args = strings(&vector["args"]);
        let targets = resolve_targets(&args);
        let mut actual = json!({ "args": args });
        if !targets.verb.is_empty() {
            actual["verb"] = json!(targets.verb);
        }
        if let Some(uncertainty) = targets.uncertainty {
            actual["uncertainty"] = json!(uncertainty);
        }
        if !targets.uncertainty_fix.is_empty() {
            actual["uncertaintyFix"] = json!(targets.uncertainty_fix);
        }
        if targets.touches_nodes {
            actual["touchesNodes"] = json!(true);
        }
        if !targets.namespace_objects.is_empty() {
            actual["namespaceObjects"] = json!(targets.namespace_objects);
        }
        if targets.unnamed_namespace_objects {
            actual["unnamedNamespaceObjects"] = json!(true);
        }
        if !targets.cluster_scoped_kinds.is_empty() {
            actual["clusterScopedKinds"] = json!(targets.cluster_scoped_kinds);
        }
        if targets.namespaced {
            actual["namespaced"] = json!(true);
        }
        if &actual != vector {
            wrong.push(format!("node: {vector}\nrust: {actual}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        vectors.len(),
        wrong.join("\n")
    );
    Ok(())
}

#[test]
fn every_argv_sets_the_namespaces_node_reads_in_it() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_write_scope.json"))?;
    let vectors = fixture["namespaces"].as_array().ok_or("no namespaces")?;
    for vector in vectors {
        let args = strings(&vector["args"]);
        let resolution = resolve_namespaces(&args);
        let mut actual = json!({ "args": args });
        if !resolution.namespaces.is_empty() {
            actual["namespaces"] = json!(resolution.namespaces);
        }
        if resolution.all_namespaces {
            actual["allNamespaces"] = json!(true);
        }
        if let Some(ambiguity) = resolution.ambiguity {
            actual["ambiguity"] = json!(ambiguity);
        }
        assert_eq!(&actual, vector);
    }
    Ok(())
}

#[test]
fn every_flag_has_the_arity_node_gives_it() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_write_scope.json"))?;
    for vector in fixture["flagArity"].as_array().ok_or("no flag arities")? {
        let arity = get_flag_arity(
            vector["name"].as_str().unwrap_or_default(),
            vector["verb"].as_str(),
        )
        .map(|arity| match arity {
            KubectlFlagArity::Value => "value",
            KubectlFlagArity::None => "none",
        });
        assert_eq!(arity, vector["arity"].as_str(), "{vector}");
    }
    Ok(())
}

#[test]
fn every_kind_spelling_names_the_cluster_scoped_kind_node_reads() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_write_scope.json"))?;
    let vectors = fixture["clusterScopedKinds"].as_array().ok_or("no kinds")?;
    assert!(vectors.len() > 700, "{} vectors", vectors.len());
    for vector in vectors {
        assert_eq!(
            get_cluster_scoped_kind(vector["rawKind"].as_str().unwrap_or_default()),
            vector["kind"].as_str(),
            "{vector}"
        );
    }
    Ok(())
}

/// A body nested thousands deep is read without the reader nesting as deep
/// (Node's `JSON.parse` takes it, and the policy refuses it as too deep).
#[test]
fn a_body_nested_thousands_deep_is_refused_as_too_deep() {
    let body = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
    let args: Vec<String> = [
        "patch",
        "deployment",
        "web",
        "-n",
        "web",
        "-p",
        body.as_str(),
    ]
    .iter()
    .map(|word| (*word).to_string())
    .collect();
    let result = evaluate_args(&args);
    assert_eq!(result.tier, KubectlCommandTier::Denied);
    assert_eq!(result.verb, "patch");
    assert_eq!(
        result.reason,
        "kubectl patch with a body nested more than 64 levels deep is never allowed for OneUptime AI (no fix needs one)"
    );
}

/// The Runner's checks before kubectl runs, in Node's order and words
/// (`KubectlExecutor.execute`): each argv, from each origin, on Runners
/// configured each way, refused with the message Node's executor gives, or
/// let through where Node's goes on to reach the cluster.
#[test]
fn the_runner_refuses_kubectl_where_and_as_nodes_executor_does() -> TestResult {
    let fixture = fixture(include_str!("../../fixtures/node_kubectl_executor.json"))?;
    let messages = strings(&fixture["messages"]);
    let records = fixture["records"].as_array().ok_or("no records")?;
    assert!(records.len() > 300, "{} records", records.len());
    let mut wrong = Vec::new();
    for record in records {
        let posture = &fixture["postures"][record["posture"].as_str().unwrap_or_default()];
        let setting = |name: &str| posture[name].as_str().map(str::to_string);
        let kubectl_posture = KubectlPosture {
            allow_writes: posture["allowWrites"].as_bool().unwrap_or_default(),
            allow_node_operations: posture["allowNodeOperations"].as_bool().unwrap_or_default(),
            write_namespaces: strings(&posture["writeNamespaces"]),
            runner_pod_namespace: setting("podNamespace"),
            allow_writes_setting: setting("allowWritesSetting"),
            allow_node_operations_setting: setting("allowNodeOperationsSetting"),
            kubernetes_agent_mode: posture["agentMode"].as_bool().unwrap_or_default(),
        };
        let origin = match record["origin"].as_str() {
            Some("AiInvestigation") => RunnerJobOrigin::AiInvestigation,
            _ => RunnerJobOrigin::AiRemediation,
        };
        let args = strings(&record["args"]);
        let expected = record["message"]
            .as_u64()
            .and_then(|index| messages.get(usize::try_from(index).ok()?))
            .cloned();
        let actual = evaluate_kubectl_argv(
            &args,
            origin,
            &kubectl_posture,
            posture["credential"].as_bool().unwrap_or_default(),
        )
        .err()
        .map(|refusal| refusal.to_string());
        if actual != expected {
            wrong.push(format!(
                "{} {:?} {args:?}\n  node: {expected:?}\n  rust: {actual:?}",
                record["posture"], record["origin"]
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        records.len(),
        wrong.join("\n")
    );
    Ok(())
}
