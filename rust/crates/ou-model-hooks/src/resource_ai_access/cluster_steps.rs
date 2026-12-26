//! What a person does about each thing that keeps OneUptime AI from a Kubernetes cluster (the
//! next steps of Node's `KubernetesClusterAiAccessService`).
//!
//! The cluster's AI agent page, the investigation and the card of its incidents, and what
//! OneUptime AI is told of it each find out for themselves what is missing. What to do about it
//! is worded here, so that all of them say the same.

use std::sync::OnceLock;

use ou_config::{published_release, EnvSource};
use ou_kubernetes::compliance::framework::is_kubernetes_namespace_name;

use crate::js;

/// Where a step sends a person. An incident shows it too, so it is never "this page".
const PAGE: &str = "the cluster's AI agent page (AI → Agent)";

/// The way out of all that the Runner of an older chart lacks: nothing in it is repaired.
const REPLACE_THE_RUNNER: &str = "Upgrade the Kubernetes agent chart: the Kubernetes AI agent replaces this Runner and your settings carry over.";

/// The release this server runs, for whoever is not given the server's settings.
pub fn running_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        let env = EnvSource::from_process_env().unwrap_or_default();
        env.app_version()
    })
}

/// The command that installs the Kubernetes AI agent, or turns it on again, as the Dashboard and
/// the docs show it. A server on a release `version` names the chart of that release: the newest
/// one may be ahead of it.
fn install_command(version: &str) -> String {
    let chart = published_release(version)
        .map_or_else(String::new, |release| format!(" --version {release}"));
    format!(
        "helm repo update\nhelm upgrade kubernetes-agent oneuptime/kubernetes-agent{chart} \\\n  --namespace oneuptime-agent --reset-then-reuse-values \\\n  --set aiAgent.enabled=true"
    )
}

/// The command that reads the logs of the Kubernetes AI agent that reported to run in
/// `namespace`. People paste it into a shell, so what is no namespace's name is left out.
pub fn agent_logs_command(namespace: Option<&str>) -> String {
    let namespace = namespace
        .map(js::trim)
        .filter(|namespace| is_kubernetes_namespace_name(namespace))
        .unwrap_or("<namespace>");
    format!("kubectl logs -n {namespace} -l component=ai-agent --tail=100")
}

/// No Kubernetes AI agent has connected for the cluster: it is to be installed or, where it is,
/// its logs say why it does not. `version` is the release this server runs.
pub fn install_the_agent(version: &str) -> String {
    format!(
        "Install the Kubernetes AI agent (use your own release name and namespace if they differ):\n\n{}\n\nAlready installed? Check its logs: {}",
        install_command(version),
        agent_logs_command(None)
    )
}

/// The agent, which reported to run in `namespace`, is offline.
pub fn check_the_agent(namespace: Option<&str>) -> String {
    format!(
        "Check the agent's pod: {}. It must be able to reach your OneUptime URL.",
        agent_logs_command(namespace)
    )
}

/// The agent's last report names no cluster, or another one.
pub fn reset_the_agent() -> String {
    format!("Reset the agent on {PAGE}; it reconnects on its own within a few minutes.")
}

/// Fixes are on, and the agent was installed without the right to change anything.
pub fn let_the_agent_make_changes() -> String {
    format!("Upgrade the Kubernetes agent chart with --set aiAgent.fixes=ask-for-approval (or automatic, or bypass-approval), which grants the write access fixes need; the complete command is on {PAGE}. List the namespaces AI may fix in aiAgent.remediation.namespaces (without it the write role is cluster-wide), and add aiAgent.remediation.nodeOperations=false to keep fixes off nodes.")
}

/// The Runner of an older chart is offline, or does not say that it runs in this cluster.
/// `version` is the release this server runs.
pub fn replace_the_runner(version: &str) -> String {
    format!("{REPLACE_THE_RUNNER}\n\n{}", install_command(version))
}

/// The Runner takes no commands of OneUptime AI.
pub fn choose_the_runner_again() -> String {
    format!("Choose the Runner again on {PAGE} to let OneUptime AI run kubectl on it.")
}

/// Fixes are on, and the Runner was installed without the right to change anything.
pub fn let_the_runner_make_changes() -> String {
    format!("{REPLACE_THE_RUNNER} Add --set aiAgent.fixes=ask-for-approval to the upgrade to let it apply fixes; the complete command is on {PAGE}.")
}

/// The Runner of the cluster was deleted while the cluster was read.
pub fn read_the_page_again() -> String {
    format!("Reload {PAGE}.")
}

/// AI investigation is off: `is_set_by_agent` where the cluster's agent decides it, which the
/// page does not change.
pub fn turn_on_investigation(is_set_by_agent: bool) -> String {
    if is_set_by_agent {
        format!("Set aiAgent.investigation=true on the Kubernetes agent chart; {PAGE} shows the command.")
    } else {
        format!("Turn on \"Investigate with kubectl\" on {PAGE}.")
    }
}

/// AI fixes are off, as [`turn_on_investigation`].
pub fn turn_on_fixes(is_set_by_agent: bool) -> String {
    if is_set_by_agent {
        format!("Set aiAgent.fixes to ask-for-approval, automatic or bypass-approval on the Kubernetes agent chart; {PAGE} shows the command.")
    } else {
        format!("Set \"Fixes\" to \"Ask for approval\", \"Automatic\" or \"Bypass approval\" on {PAGE}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the docs of OneUptime AI print: the chart's version is filled in as they are read.
    const DOCS: &str =
        include_str!("../../../../../packages/App/FeatureSet/Docs/Content/en/ai/ai-sre.md");

    #[test]
    fn a_cluster_without_an_agent_is_told_how_to_install_it_and_where_its_logs_are() {
        let step = |chart: &str| {
            format!(
                "Install the Kubernetes AI agent (use your own release name and namespace if they differ):\n\n\
                 helm repo update\n\
                 helm upgrade kubernetes-agent oneuptime/kubernetes-agent{chart} \\\n\
                 \x20 --namespace oneuptime-agent --reset-then-reuse-values \\\n\
                 \x20 --set aiAgent.enabled=true\n\n\
                 Already installed? Check its logs: kubectl logs -n <namespace> -l component=ai-agent --tail=100"
            )
        };
        for (version, chart) in [
            ("18.3.0", " --version 18.3.0"),
            ("v18.3.0", " --version 18.3.0"),
            ("18.3.0-rc.1", ""),
            ("1.0.0", ""),
            ("", ""),
        ] {
            assert_eq!(install_the_agent(version), step(chart), "{version}");
        }
    }

    #[test]
    fn the_docs_print_the_same_command() {
        let docs = DOCS.replace(
            "{{KUBERNETES_AGENT_CHART_VERSION_FLAG}}",
            " --version 18.3.0",
        );
        let command = format!("```bash\n{}\n```", install_command("18.3.0"));
        assert!(docs.contains(&command), "{command}");
    }

    #[test]
    fn the_logs_are_read_in_the_namespace_the_agent_reported() {
        for (reported, namespace) in [
            (Some("oneuptime-agent"), "oneuptime-agent"),
            (Some(" monitoring "), "monitoring"),
            (Some(""), "<namespace>"),
            (Some("web; reboot"), "<namespace>"),
            (Some("$(id)"), "<namespace>"),
            (None, "<namespace>"),
        ] {
            let logs = format!("kubectl logs -n {namespace} -l component=ai-agent --tail=100");
            assert_eq!(agent_logs_command(reported), logs);
            assert_eq!(
                check_the_agent(reported),
                format!(
                    "Check the agent's pod: {logs}. It must be able to reach your OneUptime URL."
                )
            );
        }
    }

    #[test]
    fn a_runner_is_replaced_by_the_same_command() {
        let steps = [replace_the_runner("18.3.0"), let_the_runner_make_changes()];
        for step in &steps {
            assert!(step.starts_with(REPLACE_THE_RUNNER), "{step}");
        }
        assert!(
            steps[0].ends_with(&install_command("18.3.0")),
            "{}",
            steps[0]
        );
    }

    #[test]
    fn what_the_agent_sets_is_changed_in_its_chart() {
        let of_both = |step: fn(bool) -> String| (step(true), step(false));
        for ((in_the_chart, on_the_page), value) in [
            (of_both(turn_on_investigation), "aiAgent.investigation"),
            (of_both(turn_on_fixes), "aiAgent.fixes"),
        ] {
            let (_, how) = in_the_chart.split_once(value).unwrap_or_default();
            assert!(
                how.contains("on the Kubernetes agent chart"),
                "{in_the_chart}"
            );
            assert!(!on_the_page.contains("chart"), "{on_the_page}");
        }
    }
}
