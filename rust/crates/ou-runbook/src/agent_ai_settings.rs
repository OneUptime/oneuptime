//! What OneUptime AI may do in a cluster or on a resource, once its AI agent says what it was
//! told where it runs (Node's `AgentAiSettings`, and `applyReportedAiSettings` and
//! `applyFirstConnectionDefaults` of `KubernetesAiAgentService` and `ResourceAiAgentService`).
//!
//! An agent that was told decides, whatever was chosen in OneUptime before: AI does no more than
//! the agent's configuration allows. One that was told nothing reports its defaults, which hold
//! only where nobody chose. One of a release that reports no settings gives a place nobody set up
//! the defaults of a first connection.

use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{BLUE_500, GREEN_500};
use ou_model_hooks::resource_ai_access::settings::{FixesMode, Place, SettingsSource};
use ou_model_hooks::resource_ai_access::AiResourceType;
use serde_json::{json, Value};
use uuid::Uuid;

/// What AI may do in a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Allowed {
    pub(crate) investigation: bool,
    pub(crate) fixes: FixesMode,
}

/// What an agent reports that AI may do in its place (`AgentAiSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReportedSettings {
    allowed: Allowed,
    /// Whether it was told so, or these are its defaults.
    is_configured: bool,
}

impl ReportedSettings {
    /// `parseReportedAgentAiSettings`: none when absent, and nothing allowed when unreadable.
    pub(crate) fn read(reported: Option<&Value>) -> Option<Self> {
        let reported = reported.filter(|value| !value.is_null())?;
        let is_true = |field: &str| reported.get(field) == Some(&Value::Bool(true));
        Some(Self {
            allowed: Allowed {
                investigation: is_true("investigation"),
                fixes: FixesMode::read_stored(reported.get("fixes")),
            },
            is_configured: is_true("isConfigured"),
        })
    }

    /// As the agent's row keeps them.
    pub(crate) fn to_stored(self) -> Value {
        json!({
            "investigation": self.allowed.investigation,
            "fixes": self.allowed.fixes.name(),
            "isConfigured": self.is_configured,
        })
    }
}

/// An agent and the cluster or resource it serves, as their rows say.
#[derive(Debug)]
pub(crate) struct AgentInPlace {
    pub(crate) place: Place,
    pub(crate) id: Uuid,
    pub(crate) version: Option<String>,
    /// What it says of itself, as its row keeps it.
    pub(crate) posture: Value,
    /// What AI may do in its place now.
    pub(crate) allowed: Allowed,
    /// Whether somebody chose that in OneUptime (`aiAccessConfiguredAt`).
    pub(crate) is_chosen: bool,
}

impl AgentInPlace {
    /// Who decides what AI may do in the place, and what that is.
    pub(crate) fn settle(&self) -> Settled<'_> {
        let reported = ReportedSettings::read(self.posture.get("aiSettings"));
        let (source, allowed) = match reported {
            Some(told) if told.is_configured => (SettingsSource::AgentConfiguration, told.allowed),
            _ if self.is_chosen => (SettingsSource::OneUptime, self.allowed),
            Some(ReportedSettings { allowed, .. }) => {
                let fixes = self.unasked(allowed.fixes);
                (SettingsSource::AgentDefaults, Allowed { fixes, ..allowed })
            }
            None => {
                let fixes = match self.allowed.fixes {
                    FixesMode::Disabled if self.allows_writes() => {
                        self.unasked(FixesMode::RequireApproval)
                    }
                    already => already,
                };
                let investigation = true;
                (
                    SettingsSource::OneUptime,
                    Allowed {
                        investigation,
                        fixes,
                    },
                )
            }
        };
        Settled {
            agent: self,
            source,
            allowed,
        }
    }

    /// `fixes`, where nobody asked for them: on an OpenStack cloud they stay off until somebody
    /// names a mode (`doFixesNeedASecondOptIn`).
    fn unasked(&self, fixes: FixesMode) -> FixesMode {
        match self.place {
            Place::Resource(AiResourceType::OpenStackCloud) => FixesMode::Disabled,
            _ => fixes,
        }
    }

    fn allows_writes(&self) -> bool {
        self.posture.get("allowWrites") == Some(&Value::Bool(true))
    }

    /// What the agent says under `field`, or `otherwise`.
    fn says<'a>(&'a self, field: &str, otherwise: &'a str) -> &'a str {
        let said = self.posture.get(field).and_then(Value::as_str);
        said.filter(|said| !said.is_empty()).unwrap_or(otherwise)
    }

    /// The names of the agent, and of its place in the middle of a sentence.
    fn names(&self) -> (&'static str, &'static str) {
        match self.place {
            Place::KubernetesCluster => ("Kubernetes AI agent", "cluster"),
            Place::Resource(kind) => (kind.agent_name(), kind.sentence_name()),
        }
    }

    /// What the agent is told with: the names of investigation and fixes where it runs.
    fn setting_names(&self) -> (&'static str, &'static str) {
        match self.place {
            Place::KubernetesCluster => ("aiAgent.investigation", "aiAgent.fixes"),
            Place::Resource(_) => ("ONEUPTIME_AI_INVESTIGATION", "ONEUPTIME_AI_FIXES"),
        }
    }

    /// Whether the agent runs in a cloud account, where the account's setup command put it.
    fn is_set_up_by_a_command(&self) -> bool {
        matches!(self.place, Place::Resource(kind) if kind.cloud().is_some())
    }

    /// Where an agent that may make changes makes them (`describeWriteScope`).
    fn write_scope(&self) -> String {
        let (field, within, anywhere) = match self.place {
            Place::KubernetesCluster => ("writeNamespaces", "in", "anywhere in the cluster"),
            Place::Resource(_) => (
                "writeTargets",
                "to",
                "to anything but its protected targets",
            ),
        };
        let named = self.posture.get(field).and_then(Value::as_array);
        let named: Vec<&str> = named
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if named.is_empty() {
            anywhere.to_string()
        } else {
            format!("{within} {}", named.join(", "))
        }
    }

    /// What the agent says of itself, under the line that it connected.
    fn details(&self) -> String {
        let (agent, _) = self.names();
        let id = self.id.to_string();
        let (identified_by, identity) = match self.place {
            Place::KubernetesCluster => ("Cluster identifier", "clusterIdentifier"),
            Place::Resource(_) => ("Identity", "resourceIdentifier"),
        };
        let mut lines = vec![
            FeedMarkdown::template(
                &["**Agent**: ", " (", ")"],
                &[MarkdownArg::Text(agent), MarkdownArg::Text(&id)],
            ),
            FeedMarkdown::template(
                &["**", "**: `", "`"],
                &[
                    MarkdownArg::Text(identified_by),
                    MarkdownArg::Text(self.says(identity, "")),
                ],
            ),
        ];
        let version = self.version.as_deref().unwrap_or("unknown");
        let mut facts = vec![("Agent version", version.to_string())];
        let fact = |field: &str, otherwise: &str| self.says(field, otherwise).to_string();
        match self.place {
            Place::KubernetesCluster => facts.extend([
                ("kubectl", fact("kubectlVersion", "not detected")),
                ("Agent chart", fact("agentChartVersion", "unknown")),
            ]),
            Place::Resource(_) => {
                facts.push(("Version", fact("toolVersion", "not detected")));
                let reaches = self.posture.get("reachable").and_then(Value::as_bool);
                let reaches = reaches.map(|reaches| match self.says("reachError", "") {
                    _ if reaches => "yes".to_string(),
                    "" => "no".to_string(),
                    error => format!("no ({error})"),
                });
                facts.extend(reaches.map(|reaches| ("Reachable", reaches)));
            }
        }
        lines.extend(facts.iter().map(|(name, value)| {
            FeedMarkdown::template(
                &["**", "**: ", ""],
                &[MarkdownArg::Text(name), MarkdownArg::Text(value)],
            )
        }));
        let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&lines, "\n\n").into_string()
    }
}

/// A line for the feed of a place.
#[derive(Debug)]
pub(crate) struct Line {
    pub(crate) says: String,
    /// What is folded away under it.
    pub(crate) details: Option<String>,
    pub(crate) colour: &'static str,
}

/// What AI may do in a place from now on, and who decided it.
#[derive(Debug)]
pub(crate) struct Settled<'a> {
    agent: &'a AgentInPlace,
    source: SettingsSource,
    pub(crate) allowed: Allowed,
}

impl Settled<'_> {
    /// Whether an agent's configuration decides, which nobody's choice in OneUptime outweighs.
    pub(crate) fn outweighs_a_choice(&self) -> bool {
        self.source == SettingsSource::AgentConfiguration
    }

    /// What decides, of an agent that does.
    fn set_by(&self) -> &'static str {
        if self.outweighs_a_choice() {
            "configuration"
        } else {
            "defaults"
        }
    }

    /// The place's agent connected for the first time (`writeConnectedFeedItem`).
    pub(crate) fn connected(&self) -> Line {
        let agent = self.agent;
        let (name, noun) = agent.names();
        let changes = if agent.allows_writes() {
            format!("can make changes {}", agent.write_scope())
        } else {
            "read-only".to_string()
        };
        let mut sentences = vec![format!("🤖 The {name} connected ({changes}).")];
        sentences.push(match agent.place {
            _ if self.source.is_agent() => format!(
                "What AI may do here follows the agent's {}: investigation {}, fixes {}. {}",
                self.set_by(),
                on_or_off(self.allowed.investigation),
                self.allowed.fixes.label(),
                self.how_to_change(),
            ),
            _ if self.allowed.investigation => {
                format!("AI can now use it to investigate this {noun}.")
            }
            Place::KubernetesCluster => "Investigating with kubectl is off for this cluster; turn it on on the cluster's AI agent page.".to_string(),
            Place::Resource(_) => format!("Investigating through the agent is off for this {noun}; turn it on on the {noun}'s AI agent page."),
        });
        if !self.source.is_agent() && self.allowed.fixes != agent.allowed.fixes {
            let why = match agent.place {
                Place::KubernetesCluster => "the chart allows changes",
                Place::Resource(_) => "the agent allows changes (ONEUPTIME_AI_ALLOW_WRITES=true)",
            };
            let fixes = self.allowed.fixes.label();
            sentences.push(format!("Fixes are set to \"{fixes}\", because {why}."));
        }
        Line {
            says: plain(&sentences.join(" ")),
            details: Some(agent.details()),
            colour: GREEN_500,
        }
    }

    /// Where what the agent decides is changed (`describeHowAgentAiSettingsChange`).
    fn how_to_change(&self) -> String {
        let (_, noun) = self.agent.names();
        let (investigation, fixes) = self.agent.setting_names();
        match self.agent.place {
            Place::KubernetesCluster => format!("Change it with {investigation} and {fixes} on the Kubernetes agent chart; the cluster's AI agent page shows the command."),
            _ if self.agent.is_set_up_by_a_command() => format!("To change it, run the agent's setup command again with other choices: Change on the {noun}'s AI agent page shows it."),
            Place::Resource(_) => format!("Change it with {investigation} and {fixes} where the agent runs; the {noun}'s AI agent page shows how."),
        }
    }

    /// What became different of what AI may do, if anything did: no setting changes silently.
    pub(crate) fn changed(&self) -> Option<Line> {
        let (was, now) = (self.agent.allowed, self.allowed);
        if was == now {
            return None;
        }
        if !self.source.is_agent() {
            return Some(self.became_the_defaults());
        }
        let (name, noun) = self.agent.names();
        let mut changes = Vec::new();
        if was.investigation != now.investigation {
            let (was, now) = (on_or_off(was.investigation), on_or_off(now.investigation));
            changes.push(format!("investigation {was} → {now}"));
        }
        if was.fixes != now.fixes {
            let (was, now) = (was.fixes.label(), now.fixes.label());
            changes.push(format!("fixes {was} → {now}"));
        }
        let (set_by, changes) = (self.set_by(), changes.join("; "));
        Some(Line {
            says: format!(
                "🤖 The {name}'s {set_by} changed what AI may do on this {noun}: {changes}."
            ),
            details: Some(self.where_it_is_set()),
            colour: BLUE_500,
        })
    }

    /// An agent of an old release may make changes now, or its place had investigation off
    /// (`writeDefaultsFeedItem`).
    fn became_the_defaults(&self) -> Line {
        let agent = self.agent;
        let (name, noun) = agent.names();
        let mut sentences = Vec::new();
        if self.allowed.investigation != agent.allowed.investigation {
            sentences.push(format!(
                "AI can now use the {name} to investigate this {noun}."
            ));
        }
        if self.allowed.fixes != agent.allowed.fixes {
            let (scope, fixes) = (agent.write_scope(), self.allowed.fixes.label());
            sentences.push(format!(
                "The {name} can now make changes {scope}, so fixes are set to \"{fixes}\"."
            ));
        }
        sentences.push(format!("Nobody had chosen AI settings for this {noun} yet; change them on the {noun}'s AI agent page."));
        Line {
            says: plain(&format!("🤖 {}", sentences.join(" "))),
            details: None,
            colour: BLUE_500,
        }
    }

    /// Where the agent was told, or could be, under a line that says what changed.
    fn where_it_is_set(&self) -> String {
        let (_, noun) = self.agent.names();
        let (investigation, fixes) = self.agent.setting_names();
        let is_told = self.outweighs_a_choice();
        match self.agent.place {
            Place::KubernetesCluster if is_told => format!("Set with **{investigation}** and **{fixes}** on the Kubernetes agent chart. The cluster's AI agent page shows them, with the command that changes them."),
            Place::KubernetesCluster => format!("The Kubernetes agent chart sets neither **{investigation}** nor **{fixes}**, so the agent's defaults apply: investigation on, and fixes Ask for approval when the chart allows changes, else Off. Set them on the chart to choose; the cluster's AI agent page shows the command."),
            _ if is_told && self.agent.is_set_up_by_a_command() => format!("Set by the agent's setup command, with **{investigation}** and **{fixes}**. To change them, run it again with other choices: Change on the {noun}'s AI agent page shows it."),
            Place::Resource(_) if is_told => format!("Set with **{investigation}** and **{fixes}** where the agent runs. The {noun}'s AI agent page shows them, with how to change them."),
            Place::Resource(_) => format!("Neither **{investigation}** nor **{fixes}** is set where the agent runs, so its defaults apply: investigation on, and fixes Ask for approval when it may change things (ONEUPTIME_AI_ALLOW_WRITES=true), else Off. Set them to choose; the {noun}'s AI agent page shows how."),
        }
    }
}

fn on_or_off(is_on: bool) -> &'static str {
    if is_on {
        "on"
    } else {
        "off"
    }
}

/// `text` as the feed's Markdown shows it word for word: an agent's targets are its own words.
fn plain(text: &str) -> String {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)]).into_string()
}
