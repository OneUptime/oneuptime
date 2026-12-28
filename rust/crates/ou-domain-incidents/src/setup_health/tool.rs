//! Setup Health as OneUptime AI's `get_setup_health` hands it to the model (Node's
//! `SetupHealthTools.ts`): the open findings as the person may see them, worst first, at most
//! 60, each with the page that fixes it; how many of each level there are and how many were
//! dismissed; and, when asked, the dismissed ones with why. "Is my setup OK?", "why was nobody
//! paged?" (#6812).

use serde_json::{json, Map, Value};

use super::model::{Answer, Finding, Fix};

/// The most findings one answer hands the model; the counts say how many there are
/// (`MAX_SETUP_HEALTH_FINDINGS_FOR_LLM`).
pub const MAX_FINDINGS_FOR_LLM: usize = 60;

/// Where `fix` is, by the name the menus give its page (`SETUP_HEALTH_FIX_PAGES`).
pub fn fix_page(fix: Fix) -> &'static str {
    match fix {
        Fix::MonitorCriteria => "the monitor's Criteria page",
        Fix::MonitorProbes => "the monitor's Probes page",
        Fix::MonitorOverview => "the monitor's page",
        Fix::CreateMonitor => "Monitors > Create Monitor",
        Fix::IncidentOnCallRules => "Incidents > Rules > On-Call Rules",
        Fix::AlertOnCallRules => "Alerts > Rules > On-Call Rules",
        Fix::IncidentGroupingRules => "Incidents > Rules > Grouping Rules",
        Fix::AlertGroupingRules => "Alerts > Rules > Grouping Rules",
        // No menu has the guided setup: the finding's own Set Up Paging opens it.
        Fix::OnCallGuidedSetup => "the on-call guided setup, which the finding's Set Up Paging button on Setup Health opens: it makes the project's first on-call policy with the rules that page it for every new incident and alert",
        Fix::OnCallPolicy => "the on-call policy's Escalation Rules page",
        Fix::OnCallSchedule => "the on-call schedule's page",
        Fix::OnCallReadiness => "On-Call > Readiness",
        Fix::ProjectNotificationSettings => {
            "Project Settings > Notifications > Notification Channels"
        }
        Fix::ProjectTwilioConfigs => {
            "Project Settings > Notifications > Notification Channels > More settings > Twilio Config"
        }
        Fix::ProjectSmtpConfigs => {
            "Project Settings > Notifications > Notification Channels > More settings > Custom SMTP Configs"
        }
        Fix::ProjectBilling => "Project Settings > Billing and Invoices > Billing",
        Fix::ServerSettings => {
            "the server's Admin Dashboard (Server Setup), which only its admins can open"
        }
        Fix::StatusPageResources => "the status page's Resources page",
        Fix::StatusPageDomains => "the status page's Custom Domains page",
        Fix::DashboardDomains => "the dashboard's Custom Domains page",
        Fix::FormDomains => "the form's Custom Domains page",
        Fix::ProjectOwners => "Teams (the Owners team)",
        Fix::WorkspaceNotificationRules => {
            "Incidents > the chat workspace's page (its notification rules)"
        }
        // A connection or a rule's channel that refuses posts (#12939).
        Fix::WorkspaceConnection => {
            "Project Settings > Workspace > Slack or Microsoft Teams, where it is connected again"
        }
        Fix::ProjectWorkspaceNotificationRules => {
            "Project Settings > Workspace > Notification Rules"
        }
        Fix::TelemetryIngestionKey => {
            "Project Settings > Telemetry & APM > Ingestion Keys, the key's own page"
        }
        // An owner no Created email reaches (#9371), where the card links it.
        Fix::TeamMembers => "the team's Members page",
        Fix::NetworkDeviceOwners => "the network device's Owners page",
        Fix::IncidentOwnerRules => "Incidents > Rules > Owner Rules",
        Fix::AlertOwnerRules => "Alerts > Rules > Owner Rules",
        Fix::IncidentEpisodeOwnerRules => "Incidents > Rules > Owner Rules > Episode Rules",
        Fix::AlertEpisodeOwnerRules => "Alerts > Rules > Owner Rules > Episode Rules",
        Fix::ProbeOverview => "Monitors > Settings > Probes (the probe's page)",
        Fix::RunnerOverview => "Runbooks > Runners (the runner's page)",
        Fix::HostOverview => "Hosts (the host's page)",
        Fix::KubernetesClusterOverview => "Kubernetes (the cluster's page)",
        Fix::DockerHostOverview => "Docker (the Docker host's page)",
        Fix::CloudConnect => "Cloud > Connect",
        Fix::SecurityEventConnections => "Security Events > Connections",
        Fix::DataBiConnections => "Data Observability > BI Dashboards",
        Fix::Fleet => "Inventory > Fleet",
        Fix::HostRecommendations => "Hosts (the host's Recommendations page)",
        Fix::KubernetesClusterRecommendations => {
            "Kubernetes (the cluster's Recommendations page)"
        }
        Fix::DockerHostRecommendations => "Docker (the Docker host's Recommendations page)",
    }
}

/// A finding as the model reads it (`findingForLlm`).
fn finding_for_llm(finding: &Finding) -> Map<String, Value> {
    Map::from_iter([
        ("level".to_string(), json!(finding.level.as_str())),
        ("check".to_string(), json!(finding.check.as_str())),
        ("finding".to_string(), json!(finding.sentence)),
        ("fixedOn".to_string(), json!(fix_page(finding.fix))),
    ])
}

/// What `get_setup_health` hands the model of `answer` (Node's `data`).
pub fn tool_data(answer: &Answer, include_dismissed: bool) -> Value {
    let mut data = Map::from_iter([
        (
            "counts".to_string(),
            json!({
                "pagesWillNotArrive": answer.counts.pages_will_not_arrive,
                "worthFixing": answer.counts.worth_fixing,
                "suggestion": answer.counts.suggestion,
                "dismissed": answer.dismissed.len(),
            }),
        ),
        ("monitorsChecked".to_string(), json!(answer.monitor_count)),
        ("checkedAt".to_string(), json!(answer.checked_at)),
        (
            "findings".to_string(),
            Value::Array(
                answer
                    .findings
                    .iter()
                    .take(MAX_FINDINGS_FOR_LLM)
                    .map(|finding| Value::Object(finding_for_llm(finding)))
                    .collect(),
            ),
        ),
    ]);
    if answer.findings.is_empty() {
        data.insert(
            "summary".to_string(),
            json!("Nothing to fix: no finding of any level."),
        );
    }
    if include_dismissed {
        let dismissed = answer
            .dismissed
            .iter()
            .map(|item| {
                let mut finding = finding_for_llm(&item.finding);
                let reason = if item.dismissal.reason.is_empty() {
                    "(no reason given)"
                } else {
                    item.dismissal.reason.as_str()
                };
                finding.insert("dismissedBecause".to_string(), json!(reason));
                Value::Object(finding)
            })
            .collect();
        data.insert("dismissed".to_string(), Value::Array(dismissed));
    }
    Value::Object(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_health::model::Counts;

    #[test]
    fn a_setup_with_nothing_to_fix_says_so() {
        let answer = Answer {
            findings: Vec::new(),
            dismissed: Vec::new(),
            counts: Counts {
                pages_will_not_arrive: 0,
                worth_fixing: 0,
                suggestion: 0,
                needs_a_look: 0,
            },
            monitor_count: 3,
            checked_at: "2026-12-19T10:00:00.000Z".to_string(),
        };
        assert_eq!(
            tool_data(&answer, true),
            json!({
                "counts": { "pagesWillNotArrive": 0, "worthFixing": 0, "suggestion": 0, "dismissed": 0 },
                "monitorsChecked": 3,
                "checkedAt": "2026-12-19T10:00:00.000Z",
                "findings": [],
                "summary": "Nothing to fix: no finding of any level.",
                "dismissed": [],
            })
        );
    }
}
