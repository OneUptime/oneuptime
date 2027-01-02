//! A cluster's in-cluster Runner, which the kubernetes-agent charts 14.0.2 to 14.0.8 installed, as
//! it registers: its name, which registration may take its place, and what its cluster's feed is
//! told (Node's `KubernetesClusterAiAccessService.registerKubernetesAgentRunner`).
//!
//! A registration presents the project's telemetry ingestion key, which every collector of the
//! project holds. So the key alone never replaces a Runner that is online, never takes over what
//! an operator gave a Runner, and never binds a cluster whose Runner an operator took away.

use crate::agent_posture::capped;
use crate::engine::RunnerConnectionStatus;
use crate::server_api::{
    is_runner_online, MAX_AI_AGENTS_PER_PROJECT, MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR,
    RUNNER_ALIVE_WINDOW_SECONDS,
};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use ou_config::{js, setup::is_shipped_secret_value};
use ou_crypto::timing_safe_equal;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{BLUE_500, GREEN_500, YELLOW_500};
use ou_model_hooks::resource_ai_access::{cluster_steps, settings::FixesMode};
use ou_model_hooks::runner::{
    is_kubernetes_agent_runner_of, is_kubernetes_agent_runner_row, reports_another_cluster,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// The longest name of a cluster, in UTF-16 units (`ColumnLength.ShortText`).
const MAX_NAME_LENGTH: usize = 100;
/// When a Runner refused because its cluster's Kubernetes AI agent is online tries again
/// (`SUPERSEDED_BY_AI_AGENT_RETRY_AFTER_SECONDS`).
const AI_AGENT_ONLINE_RETRY_AFTER_SECONDS: i64 = 60;
const ALIVE_WINDOW_MINUTES: i64 = RUNNER_ALIVE_WINDOW_SECONDS / 60;
/// The most namespaces that are kept of those an agent may write in: as many as Kubernetes
/// supports in a cluster.
const MAX_WRITE_NAMESPACES: usize = 10_000;
/// How much of each name is kept: one character more than a namespace's has, so that what is
/// longer still names none.
const MAX_NAMESPACE_LENGTH: usize = 64;

/// What a registering Runner asks for.
#[derive(Debug)]
pub(crate) struct Registration<'a> {
    pub(crate) project_id: Uuid,
    /// The cluster the chart names, as [`named_cluster`] reads it.
    pub(crate) cluster: &'a str,
    pub(crate) agent_version: Option<&'a str>,
    /// The key it holds: proof that it is the Runner that registered before.
    pub(crate) previous_key: Option<&'a str>,
    /// What it may do in its cluster, as [`reported_posture`] reads it.
    pub(crate) posture: Map<String, Value>,
    pub(crate) now: DateTime<Utc>,
}

/// What a registration did.
#[derive(Debug)]
pub(crate) struct Registered {
    pub(crate) runner_id: Uuid,
    pub(crate) runner_key: String,
    pub(crate) cluster_id: Uuid,
    pub(crate) binding: Binding,
}

/// Why a registration is refused; nothing was changed for it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) status: StatusCode,
    pub(crate) message: String,
    /// What the Runner tells a wait that ends by itself apart by.
    pub(crate) reason: Option<&'static str>,
    pub(crate) retry_after_seconds: Option<i64>,
}

impl Refusal {
    fn plain(status: StatusCode, message: String) -> Self {
        Self {
            status,
            message,
            reason: None,
            retry_after_seconds: None,
        }
    }

    fn for_reason(reason: &'static str, message: String) -> Self {
        Self {
            reason: Some(reason),
            ..Self::plain(StatusCode::FORBIDDEN, message)
        }
    }

    /// The cluster's Kubernetes AI agent, which replaces this Runner, is online.
    pub(crate) fn ai_agent_online(cluster: &str) -> Self {
        Self {
            retry_after_seconds: Some(AI_AGENT_ONLINE_RETRY_AFTER_SECONDS),
            ..Self::for_reason(
                "superseded_by_ai_agent",
                format!("The Kubernetes AI agent of cluster \"{cluster}\" is online and replaces this in-cluster Runner, so the Runner was not registered. Nothing needs to be done: upgrading the Kubernetes agent chart removes the Runner, and it is admitted again only if the AI agent stops (for example after a helm rollback)."),
            )
        }
    }
}

/// The cluster a registration names, trimmed: one that a cluster's row can keep.
pub(crate) fn named_cluster(body: &Value) -> Result<&str, Refusal> {
    let cluster = js::trim(
        body.get("clusterName")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if cluster.is_empty() {
        return Err(Refusal::plain(
            StatusCode::BAD_REQUEST,
            "clusterName is required.".to_string(),
        ));
    }
    let length = js::utf16_len(cluster);
    if length > MAX_NAME_LENGTH {
        return Err(Refusal::plain(
            StatusCode::BAD_REQUEST,
            format!("clusterName is {length} characters long; OneUptime accepts Kubernetes cluster names of up to {MAX_NAME_LENGTH} characters. Set a shorter clusterName on the Kubernetes agent chart."),
        ));
    }
    Ok(cluster)
}

/// The name this server gave a cluster's in-cluster Runner before it gave it Node's
/// ([`ou_model_hooks::runner::kubernetes_agent_runner_name`]).
pub(crate) fn earlier_runner_name(cluster: &str) -> String {
    format!("k8s-runner-{cluster}").chars().take(100).collect()
}

/// What a Runner says it may do in its cluster (`parsePostureFields`), read strictly: a field of
/// another type is one it did not send, and of one that is longer than any real one is, its
/// beginning is kept.
fn posture_fields(raw: &Value) -> Map<String, Value> {
    let is_named = |text: &&str| !text.is_empty();
    let text = |field: &str| raw.get(field).and_then(Value::as_str).map(capped);
    let mut posture = Map::new();
    posture.insert(
        "allowWrites".to_string(),
        json!(raw.get("allowWrites") == Some(&Value::Bool(true))),
    );
    for (field, said) in [
        ("clusterIdentifier", text("clusterIdentifier")),
        ("kubectlVersion", text("kubectlVersion")),
        ("agentChartVersion", text("agentChartVersion")),
        ("podNamespace", text("podNamespace").filter(is_named)),
    ] {
        if let Some(said) = said {
            posture.insert(field.to_string(), json!(said));
        }
    }
    if let Some(Value::Bool(allowed)) = raw.get("allowNodeOperations") {
        posture.insert("allowNodeOperations".to_string(), json!(allowed));
    }
    if let Some(Value::Array(namespaces)) = raw.get("writeNamespaces") {
        let named: Vec<&str> = namespaces
            .iter()
            .filter_map(Value::as_str)
            .filter(is_named)
            .take(MAX_WRITE_NAMESPACES)
            .map(|name| js::utf16_prefix(name, MAX_NAMESPACE_LENGTH))
            .collect();
        posture.insert("writeNamespaces".to_string(), json!(named));
    }
    posture
}

/// What the Runner registering for `cluster` says it may do there
/// (`RunnerIngressAPI.parseRegistrationPosture`). Which cluster it is in is not its to say.
pub(crate) fn reported_posture(body: &Value, cluster: &str) -> Map<String, Value> {
    let mut posture = posture_fields(body);
    posture.insert("clusterIdentifier".to_string(), json!(cluster));
    posture.insert("inCluster".to_string(), json!(true));
    posture
}

fn stored_posture(host_info: &Value) -> Option<Map<String, Value>> {
    let posture = host_info.get("kubernetes").filter(|raw| raw.is_object())?;
    Some(posture_fields(posture))
}

/// Whether a Runner that is bound to `cluster`, or bears its name, is its in-cluster Runner.
pub(crate) fn is_runner_of(name: &str, host_info: &Value, cluster: &str) -> bool {
    // Of another name and without a posture: as this server wrote it before it gave it either.
    let is_an_earlier_one = !is_kubernetes_agent_runner_row(Some(name), None)
        && host_info.get("isKubernetesAgentMode") == Some(&Value::Bool(true))
        && !reports_another_cluster(host_info, cluster);
    is_an_earlier_one || is_kubernetes_agent_runner_of(name, host_info, cluster)
}

/// The Runner a registration finds: the one that has its cluster's name.
#[derive(Debug)]
pub(crate) struct KnownRunner {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) key: Option<String>,
    pub(crate) host_info: Value,
    pub(crate) last_alive: Option<DateTime<Utc>>,
    pub(crate) status: RunnerConnectionStatus,
}

/// Why a registration may take a Runner's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    /// It presented the Runner's key.
    SameKey,
    SignedOff,
    NeverConnected,
    Offline,
}

impl KnownRunner {
    /// Whether `asked` may take this Runner's place, as far as its key and its silence say
    /// (`assertRunnerMayBeReKeyed`). One admitted without the key takes over nothing an
    /// operator gave the Runner: see [`Holdings::refusal`].
    pub(crate) fn admits(&self, asked: &Registration<'_>) -> Result<Admission, Refusal> {
        let cluster = asked.cluster;
        let name = &self.name;
        if reports_another_cluster(&self.host_info, cluster) {
            return Err(Refusal::for_reason(
                "runner_belongs_to_another_cluster",
                format!("Upgrade the Kubernetes agent chart of cluster \"{cluster}\": its Kubernetes AI agent replaces the in-cluster Runner and does not need Runner \"{name}\". That Runner already exists in this project but reports that it is the in-cluster Runner of a different cluster, so it was not reused for cluster \"{cluster}\"."),
            ));
        }
        // A key that ships with OneUptime proves nothing.
        let presented = asked
            .previous_key
            .filter(|key| !is_shipped_secret_value(Some(key)));
        if let (Some(presented), Some(key)) = (presented, &self.key) {
            if !key.is_empty() && timing_safe_equal(presented, key) {
                return Ok(Admission::SameKey);
            }
        }
        let Some(last_alive) = self.last_alive else {
            return Ok(Admission::NeverConnected);
        };
        // How long until its last heartbeat no longer keeps it online.
        let left = RUNNER_ALIVE_WINDOW_SECONDS * 1000
            - asked
                .now
                .signed_duration_since(last_alive)
                .num_milliseconds();
        if is_runner_online(self.last_alive, self.status, asked.now) {
            return Err(Refusal {
                retry_after_seconds: Some((left + 999).div_euclid(1000).max(1)),
                ..Refusal::for_reason(
                    "previous_instance_online",
                    format!("Runner \"{name}\" for cluster \"{cluster}\" is online, so this registration was refused and its key was not changed. A registration replaces a Runner only once it has been offline for {ALIVE_WINDOW_MINUTES} minutes, or when the request presents that Runner's current key as previousRunnerKey. If the Runner pod just restarted, keep retrying: it is admitted as soon as the previous instance's last heartbeat is older than {ALIVE_WINDOW_MINUTES} minutes (a pod that shuts down cleanly can call /runner-ingest/disconnect to skip the wait)."),
                )
            });
        }
        Ok(if left > 0 {
            Admission::SignedOff
        } else {
            Admission::Offline
        })
    }

    /// What this Runner's row keeps of what it may do, now that it registers again
    /// (`keepStoredWriteScope`): an agent of an old release leaves out where it may write, and
    /// is not read as one that may write everywhere.
    pub(crate) fn posture_now(&self, asked: &Registration<'_>) -> Map<String, Value> {
        let mut posture = asked.posture.clone();
        let stored = stored_posture(&self.host_info).unwrap_or_default();
        for (field, kept) in stored {
            if ["writeNamespaces", "podNamespace"].contains(&field.as_str()) {
                posture.entry(field).or_insert(kept);
            }
        }
        posture
    }
}

/// What a Runner holds beyond what its registration gave it (`getRunnerHoldingsBeyondDefaults`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Holdings {
    pub(crate) runs_runbooks: bool,
    pub(crate) repositories: i64,
    pub(crate) secrets: i64,
    pub(crate) other_clusters: i64,
}

impl Holdings {
    /// Why a registration of `cluster` without the key of `runner` may not have it, when it
    /// holds something: its key is as good as a restarted pod's to anyone with an ingestion key.
    pub(crate) fn refusal(self, runner: &str, cluster: &str) -> Option<Refusal> {
        let Self {
            runs_runbooks,
            repositories,
            secrets,
            other_clusters,
        } = self;
        let held = [
            (
                runs_runbooks,
                "\"Runs Runbooks\" is on".to_string(),
                "turn off \"Runs Runbooks\"".to_string(),
            ),
            (
                repositories > 0,
                format!("the Runner of {repositories} code repository(ies)"),
                format!("pick another Runner in the settings of its {repositories} code repository(ies) in Code"),
            ),
            (
                secrets > 0,
                format!("{secrets} secret runbook variable(s) assigned"),
                format!("unassign its {secrets} secret runbook variable(s)"),
            ),
            (
                other_clusters > 0,
                format!("the AI access Runner of {other_clusters} other cluster(s)"),
                format!("clear the Runner on the AI agent page of the {other_clusters} other cluster(s) bound to it"),
            ),
        ];
        let (what, remedies): (Vec<String>, Vec<String>) = held
            .into_iter()
            .filter(|(is_held, _, _)| *is_held)
            .map(|(_, what, remedy)| (what, remedy))
            .unzip();
        (!what.is_empty()).then(|| {
            let (what, remedies) = (what.join("; "), remedies.join("; "));
            Refusal::for_reason(
                "runner_holds_more_than_defaults",
                format!("Upgrade the Kubernetes agent chart: its Kubernetes AI agent replaces this in-cluster Runner. Or, under Runbooks → Runners, on Runner \"{runner}\": {remedies}. It is offline, but it holds more than an in-cluster Runner's defaults ({what}), so a registration for cluster \"{cluster}\" that does not present its current key may not take it over, and its key was not changed."),
            )
        })
    }
}

/// How long the Kubernetes AI agent of a cluster has been there before its in-cluster Runner is
/// removed (`LEGACY_RUNNER_RETIREMENT_AGENT_AGE_HOURS`): a chart that is rolled back at once finds
/// its Runner again.
pub(crate) const AGENT_STAYS_AFTER_HOURS: i64 = 24;
/// How long nothing was heard from that Runner (`LEGACY_RUNNER_RETIREMENT_OFFLINE_DAYS`).
pub(crate) const RUNNER_UNUSED_AFTER_DAYS: i64 = 7;
/// How often a cluster is looked at for such a Runner (`LEGACY_RUNNER_RETIREMENT_CHECK_INTERVAL_MS`).
const LOOKS_FOR_UNUSED_EVERY_HOURS: i64 = 1;

/// When the cluster of each Kubernetes AI agent was last looked at for an in-cluster Runner that
/// nobody needs any more.
#[derive(Debug, Default)]
pub(crate) struct UnusedRunnerLooks(Mutex<HashMap<Uuid, DateTime<Utc>>>);

impl UnusedRunnerLooks {
    /// Whether the cluster of `agent_id` is to be looked at now, which then counts as done.
    pub(crate) fn is_due(&self, agent_id: Uuid, now: DateTime<Utc>) -> bool {
        let recent = now - Duration::hours(LOOKS_FOR_UNUSED_EVERY_HOURS);
        let mut looks = self.0.lock();
        if looks.get(&agent_id).is_some_and(|at| *at > recent) {
            return false;
        }
        // An agent that is no longer heard from is forgotten.
        looks.retain(|_, at| *at > recent);
        looks.insert(agent_id, now);
        true
    }
}

/// What the feed of a cluster says once its unused Runner is removed.
pub(crate) fn removed_line(runner: &str) -> String {
    let days = RUNNER_UNUSED_AFTER_DAYS.to_string();
    FeedMarkdown::template(
        &["🧹 The previous in-cluster Runner **", "** was removed. The Kubernetes AI agent replaced it, and it had been offline for over ", " days."],
        &[MarkdownArg::Text(runner), MarkdownArg::Text(&days)],
    )
    .into_string()
}

/// Whether a project that has `total` in-cluster Runners, `last_hour` of them made in the last
/// hour, may have another (`assertAgentRunnerMayBeCreated`).
pub(crate) fn may_be_made(total: i64, last_hour: i64) -> Result<(), Refusal> {
    let message = if total >= MAX_AI_AGENTS_PER_PROJECT {
        format!("This project already has {total} in-cluster Runners, which is its limit ({MAX_AI_AGENTS_PER_PROJECT}). Delete the Runners of clusters that no longer exist under Runbooks → Runners, then retry.")
    } else if last_hour >= MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR {
        format!("{last_hour} in-cluster Runners were registered in this project in the last hour, which is its limit ({MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR}). The Runner will be admitted when it retries later.")
    } else {
        return Ok(());
    };
    Err(Refusal::plain(StatusCode::TOO_MANY_REQUESTS, message))
}

/// What a registration made of its cluster's Runner (`KubernetesAgentRunnerBindingState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Binding {
    /// Nobody had set the cluster up: bound, with the chart's defaults.
    First,
    /// An operator had, or its AI agent was there: bound, and nothing else changed.
    KeepingSettings,
    /// It was bound to this Runner.
    Already,
    /// It is bound to a Runner an operator picked.
    ToAnother,
    /// It had a Runner that an operator took away, or AI has worked in it.
    LeftUnbound,
}

impl Binding {
    /// As a registration is answered it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::First => "first_bind",
            Self::KeepingSettings => "bound_keeping_operator_settings",
            Self::Already => "already_bound",
            Self::ToAnother => "bound_to_other_runner",
            Self::LeftUnbound => "left_unbound_by_operator",
        }
    }

    /// Whether the cluster is bound to the Runner that registered.
    pub(crate) fn is_bound(self) -> bool {
        matches!(self, Self::First | Self::KeepingSettings | Self::Already)
    }
}

/// How AI reaches a cluster when a Runner registers for it.
#[derive(Debug, Default)]
pub(crate) struct ClusterAccess {
    pub(crate) runner_id: Option<Uuid>,
    /// Whether the Runner it is bound to is still there.
    pub(crate) is_runner_there: bool,
    /// Whether a Runner was ever bound to it (`aiAccessRunnerBoundAt`).
    pub(crate) had_a_runner: bool,
    /// Whether AI has run kubectl in it, with an answer or an error.
    pub(crate) has_been_worked_in: bool,
    /// Whether an operator set it up (`aiAccessConfiguredAt`).
    pub(crate) is_configured: bool,
    pub(crate) is_investigation_on: bool,
    pub(crate) fixes: FixesMode,
    /// What its Kubernetes AI agent said it may do, when it has one: offline, or the
    /// registration is refused.
    pub(crate) ai_agent: Option<Value>,
}

impl ClusterAccess {
    /// What a registration makes of the cluster's Runner; `known` is the Runner it found.
    pub(crate) fn binding(&self, known: Option<Uuid>) -> Binding {
        match self.runner_id {
            Some(_) if self.runner_id == known => Binding::Already,
            Some(_) if self.is_runner_there => Binding::ToAnother,
            // Its Runner is being deleted, which clears the binding.
            Some(_) => Binding::LeftUnbound,
            None if self.had_a_runner || self.has_been_worked_in => Binding::LeftUnbound,
            None if self.is_configured || self.ai_agent.is_some() => Binding::KeepingSettings,
            None => Binding::First,
        }
    }

    /// The fixes AI may make once the cluster is bound the first time
    /// (`getFirstBindRemediationMode`): what an operator chose, or else what the chart allows.
    pub(crate) fn first_fixes(&self, posture: &Map<String, Value>) -> FixesMode {
        match self.fixes {
            FixesMode::Disabled if allows_writes(posture) => FixesMode::RequireApproval,
            chosen => chosen,
        }
    }
}

fn allows_writes(posture: &Map<String, Value>) -> bool {
    posture.get("allowWrites") == Some(&Value::Bool(true))
}

/// The description of a new in-cluster Runner.
pub(crate) fn description(cluster: &str) -> String {
    format!("In-cluster Runner installed by the OneUptime Kubernetes agent chart (aiAccess.enabled=true). Gives OneUptime AI kubectl access to cluster \"{cluster}\". It never runs runbooks or code fixes.")
}

/// A registration that was admitted, for the cluster's feed.
#[derive(Debug)]
pub(crate) struct Told<'a> {
    pub(crate) runner_id: Uuid,
    pub(crate) runner: &'a str,
    pub(crate) access: &'a ClusterAccess,
    pub(crate) posture: &'a Map<String, Value>,
    pub(crate) binding: Binding,
    /// None for a new Runner.
    pub(crate) admission: Option<Admission>,
}

impl Told<'_> {
    fn text(&self, field: &str) -> &str {
        self.posture
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    /// How the Runner came by its key (`describeRegistration`).
    fn registered(&self) -> String {
        let why = match self.admission {
            None => return "registered".to_string(),
            Some(Admission::SameKey) => {
                return "re-registered (its key was rotated; it presented its current key)"
                    .to_string()
            }
            Some(Admission::SignedOff) => "the previous instance had signed off",
            Some(Admission::NeverConnected) => "the Runner had never connected",
            Some(Admission::Offline) => "the previous instance had stopped heartbeating",
        };
        format!("re-registered and its key was rotated WITHOUT proof of continuity (it did not present its previous key; admitted because {why})")
    }

    /// What the cluster's feed says, and in which colour (`writeRegistrationFeedItem`).
    pub(crate) fn line(&self) -> (String, &'static str) {
        let runner = MarkdownArg::Text(self.runner);
        let writes = if allows_writes(self.posture) {
            "writes allowed"
        } else {
            "read-only"
        };
        let writes = MarkdownArg::Text(writes);
        let registered = self.registered();
        let registered = MarkdownArg::Text(&registered);
        let is_beside_its_agent = self.access.ai_agent.is_some();
        let start = "🤖 The in-cluster Runner **";
        let (line, colour) = match self.binding {
            Binding::First => (
                FeedMarkdown::template(
                    &[start, "** registered from the Kubernetes agent chart (", ") and was bound as this cluster's AI access Runner. AI investigation is on; AI remediation is ", "."],
                    &[runner, writes, MarkdownArg::Text(&described(self.access.first_fixes(self.posture)))],
                ),
                GREEN_500,
            ),
            Binding::KeepingSettings if is_beside_its_agent && !self.access.is_configured => (
                FeedMarkdown::template(
                    &[start, "** ", " from the Kubernetes agent chart (", ") while this cluster's Kubernetes AI agent is offline, and was bound so AI works through it: no Runner was bound here before and AI had not run kubectl here yet. No AI setting was changed. The Kubernetes AI agent takes over again as soon as it is back online."],
                    &[runner, registered, writes],
                ),
                GREEN_500,
            ),
            Binding::KeepingSettings => (
                FeedMarkdown::template(
                    &[start, "** ", " from the Kubernetes agent chart (", ") and was bound as this cluster's AI access Runner. AI access had already been configured on the cluster's AI agent page, so no AI setting was changed: AI investigation with kubectl is ", " and AI remediation is ", ", as an operator chose."],
                    &[
                        runner,
                        registered,
                        writes,
                        MarkdownArg::Text(if self.access.is_investigation_on { "on" } else { "off" }),
                        MarkdownArg::Text(&described(self.access.fixes)),
                    ],
                ),
                GREEN_500,
            ),
            // Nobody unbound it: the work done in it was its agent's.
            Binding::LeftUnbound
                if is_beside_its_agent
                    && !self.access.had_a_runner
                    && self.access.runner_id.is_none() =>
            (
                FeedMarkdown::template(
                    &[start, "** ", " (", ") while this cluster's Kubernetes AI agent is offline, and was left unbound: AI has already run kubectl on this cluster (through its Kubernetes AI agent, or a Runner that is no longer bound), and a registering Runner is never bound over that history. No AI setting was changed. AI reaches this cluster again when its Kubernetes AI agent is back online: check the agent's pod with `", "`, or upgrade the Kubernetes agent chart again."],
                    &[runner, registered, writes, MarkdownArg::Text(&self.agent_logs_command())],
                ),
                BLUE_500,
            ),
            Binding::LeftUnbound => (
                FeedMarkdown::template(
                    &[start, "** ", " (", "), but no Runner is bound to this cluster although one was before (or AI already ran kubectl here) — the binding was cleared by an operator, or the Runner it was bound to was deleted — so it was left unbound and no AI switch was changed. Upgrade the Kubernetes agent chart to use the Kubernetes AI agent instead."],
                    &[runner, registered, writes],
                ),
                BLUE_500,
            ),
            Binding::ToAnother => (
                FeedMarkdown::template(
                    &[start, "** ", " (", "), but this cluster is bound to a different Runner in the dashboard, so it was not used."],
                    &[runner, registered, writes],
                ),
                BLUE_500,
            ),
            Binding::Already if self.admission == Some(Admission::SameKey) => (
                FeedMarkdown::template(
                    &["🔑 The in-cluster Runner **", "** re-registered and its key was rotated (", "). It presented its current key, so this is the same Runner."],
                    &[runner, writes],
                ),
                BLUE_500,
            ),
            // A restarted pod looks like this, and so does anyone who holds the ingestion key.
            Binding::Already => (
                FeedMarkdown::template(
                    &["🔑 The in-cluster Runner **", "** ", " (", "). That is expected when the agent's Runner pod restarts or is upgraded. If it did not, someone holding this project's telemetry ingestion key registered in its place: disable that key and delete this Runner so the agent registers afresh."],
                    &[runner, registered, writes],
                ),
                YELLOW_500,
            ),
        };
        (line.into_string(), colour)
    }

    /// Where to look why the cluster's AI agent is offline.
    fn agent_logs_command(&self) -> String {
        let posture = self.access.ai_agent.as_ref();
        let namespace = posture.and_then(|posture| posture.get("podNamespace"));
        cluster_steps::agent_logs_command(namespace.and_then(Value::as_str))
    }

    /// What the feed's line says beside, folded away.
    pub(crate) fn details(&self) -> String {
        let or = |text: &str, other: &str| if text.is_empty() { other } else { text }.to_string();
        let id = self.runner_id.to_string();
        let kubectl = or(self.text("kubectlVersion"), "not detected");
        let chart = or(self.text("agentChartVersion"), "unknown");
        let lines = [
            FeedMarkdown::template(
                &["**Runner**: ", " (", ")"],
                &[MarkdownArg::Text(self.runner), MarkdownArg::Text(&id)],
            ),
            FeedMarkdown::template(
                &["**Cluster identifier**: `", "`"],
                &[MarkdownArg::Text(self.text("clusterIdentifier"))],
            ),
            FeedMarkdown::template(&["**kubectl**: ", ""], &[MarkdownArg::Text(&kubectl)]),
            FeedMarkdown::template(&["**Agent chart**: ", ""], &[MarkdownArg::Text(&chart)]),
        ];
        let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&lines, "\n\n").into_string()
    }
}

/// A mode as the AI agent page shows it (`describeRemediationMode`).
fn described(fixes: FixesMode) -> String {
    match fixes {
        FixesMode::Disabled => "Disabled".to_string(),
        chosen => format!("\"{}\"", chosen.label()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_model_hooks::runner::kubernetes_agent_runner_name;
    use std::error::Error;

    #[test]
    fn a_cluster_is_looked_at_once_an_hour_for_a_runner_nobody_needs() {
        let looks = UnusedRunnerLooks::default();
        let (one, other, start) = (Uuid::new_v4(), Uuid::new_v4(), Utc::now());
        for (agent, minutes, is_due) in [
            (one, 0, true),
            (one, 1, false),
            (other, 30, true),
            (one, 59, false),
            (one, 60, true),
            (other, 61, false),
            (one, 119, false),
        ] {
            let now = start + Duration::minutes(minutes);
            assert_eq!(looks.is_due(agent, now), is_due, "after {minutes} minutes");
        }
        // Nothing is kept of an agent that is no longer heard from.
        assert!(looks.is_due(one, start + Duration::hours(9)));
        assert_eq!(looks.0.lock().len(), 1);
    }

    const RECORDED: &str = include_str!("../tests/fixtures/in_cluster_runner_registrations.json");

    #[test]
    fn a_runner_has_nodes_name_however_long_its_clusters_is() -> Result<(), Box<dyn Error>> {
        let recorded: Value = serde_json::from_str(RECORDED)?;
        let names = recorded["names"].as_array().ok_or("no names")?;
        assert_eq!(names.len(), 7);
        for name in names {
            let cluster = name["cluster"].as_str().ok_or("no cluster")?;
            assert_eq!(json!(kubernetes_agent_runner_name(cluster)), name["runner"]);
        }
        Ok(())
    }

    /// Kept with the agent's row, and read again with it.
    #[test]
    fn of_what_an_agent_says_of_its_cluster_no_more_is_kept_than_clusters_have() {
        let long = "x".repeat(100_000);
        let namespaces: Vec<String> = (0..12_000).map(|n| format!("team-{n}")).collect();
        let posture = reported_posture(
            &json!({
                "kubectlVersion": long, "agentChartVersion": long, "podNamespace": long,
                "writeNamespaces": namespaces,
            }),
            "prod-eu",
        );
        for field in ["kubectlVersion", "agentChartVersion", "podNamespace"] {
            let kept = posture.get(field).and_then(Value::as_str).map(str::len);
            assert_eq!(kept, Some(256), "{field}");
        }
        assert!(posture.get("writeNamespaces") == Some(&json!(namespaces[..10_000])));
        // No namespace has such a name: that is not the empty list, which says everywhere.
        let posture = reported_posture(&json!({ "writeNamespaces": [long] }), "prod-eu");
        assert!(posture.get("writeNamespaces") == Some(&json!(["x".repeat(64)])));
    }

    #[test]
    fn a_runner_keeps_its_place_until_five_minutes_have_passed() {
        let now = Utc::now();
        let asked = Registration {
            project_id: Uuid::nil(),
            cluster: "prod-eu",
            agent_version: None,
            previous_key: None,
            posture: Map::new(),
            now,
        };
        let admitted = |milliseconds: i64, status: RunnerConnectionStatus| {
            let runner = KnownRunner {
                id: Uuid::nil(),
                name: kubernetes_agent_runner_name("prod-eu"),
                key: Some("own-key".to_string()),
                host_info: Value::Null,
                last_alive: Some(now - Duration::milliseconds(milliseconds)),
                status,
            };
            runner
                .admits(&asked)
                .map_err(|refusal| (refusal.reason, refusal.retry_after_seconds))
        };
        let online = RunnerConnectionStatus::Connected;
        let wait = |seconds: i64| Err((Some("previous_instance_online"), Some(seconds)));
        assert_eq!(admitted(-5_000, online), wait(305));
        assert_eq!(admitted(0, online), wait(300));
        assert_eq!(admitted(298_500, online), wait(2));
        assert_eq!(admitted(299_999, online), wait(1));
        assert_eq!(admitted(300_000, online), Ok(Admission::Offline));
        let signed_off = RunnerConnectionStatus::Disconnected;
        assert_eq!(admitted(299_999, signed_off), Ok(Admission::SignedOff));
        assert_eq!(admitted(300_000, signed_off), Ok(Admission::Offline));
    }
}
