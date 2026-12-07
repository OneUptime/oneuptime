import SetupHealthService from "../../../Services/SetupHealthService";
import { AIChatCitationTargetType } from "../../../../Types/AI/AIChatTypes";
import { JSONObject } from "../../../../Types/JSON";
import Permission from "../../../../Types/Permission";
import {
  DismissedSetupHealthFinding,
  SetupHealthAnswer,
  SetupHealthFinding,
  SetupHealthFix,
} from "../../../../Types/SetupHealth/SetupHealth";
import {
  ObservabilityTool,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";

import { AI_TOOL_CITATIONS } from "../../../../Types/AI/AIReadTableWords";
import { citationSentence } from "./ReadTableWords";
/*
 * "IS MY SETUP OK?" (#6812): the project's Setup health - what would stop
 * the right people from being told when something breaks, worst first,
 * each finding with the page that fixes it - read as the person may see
 * it (SetupHealthService.getForCaller), so Ask AI is never told of a
 * record its asker may not read.
 */

export const GET_SETUP_HEALTH_TOOL_NAME: string = "get_setup_health";

// The Setup health page, as the Dashboard's page catalog writes its address.
export const SETUP_HEALTH_DASHBOARD_PATH: string =
  "/dashboard/:projectId/home/setup-health";

// The most findings one answer hands the model; the counts say how many there are.
export const MAX_SETUP_HEALTH_FINDINGS_FOR_LLM: number = 60;

// Everyone in the project may ask: each is told only what they may read.
const SETUP_HEALTH_TOOL_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
];

// Where each fix is, by the name the menus give its page.
export const SETUP_HEALTH_FIX_PAGES: Readonly<Record<SetupHealthFix, string>> =
  {
    [SetupHealthFix.MonitorCriteria]: "the monitor's Criteria page",
    [SetupHealthFix.MonitorProbes]: "the monitor's Probes page",
    [SetupHealthFix.MonitorOverview]: "the monitor's page",
    [SetupHealthFix.CreateMonitor]: "Monitors > Create Monitor",
    [SetupHealthFix.IncidentOnCallRules]: "Incidents > Rules > On-Call Rules",
    [SetupHealthFix.AlertOnCallRules]: "Alerts > Rules > On-Call Rules",
    /*
     * No menu has the guided setup: the finding's own Set Up Paging opens
     * it (SetupHealthWords), as the monitor's card does.
     */
    [SetupHealthFix.OnCallGuidedSetup]:
      "the on-call guided setup, which the finding's Set Up Paging button on Setup Health opens: it makes the project's first on-call policy with the rules that page it for every new incident and alert",
    [SetupHealthFix.OnCallPolicy]: "the on-call policy's Escalation Rules page",
    [SetupHealthFix.OnCallSchedule]: "the on-call schedule's page",
    [SetupHealthFix.OnCallReadiness]: "On-Call > Readiness",
    [SetupHealthFix.ProjectNotificationSettings]:
      "Project Settings > Notifications > Notification Channels",
    [SetupHealthFix.ProjectTwilioConfigs]:
      "Project Settings > Notifications > Notification Channels > More settings > Twilio Config",
    [SetupHealthFix.ProjectSmtpConfigs]:
      "Project Settings > Notifications > Notification Channels > More settings > Custom SMTP Configs",
    [SetupHealthFix.ProjectBilling]:
      "Project Settings > Billing and Invoices > Billing",
    [SetupHealthFix.ServerSettings]:
      "the server's Admin Dashboard (Server Setup), which only its admins can open",
    [SetupHealthFix.StatusPageResources]: "the status page's Resources page",
    [SetupHealthFix.StatusPageDomains]: "the status page's Custom Domains page",
    [SetupHealthFix.DashboardDomains]: "the dashboard's Custom Domains page",
    [SetupHealthFix.FormDomains]: "the form's Custom Domains page",
    [SetupHealthFix.ProjectOwners]: "Teams (the Owners team)",
    [SetupHealthFix.WorkspaceNotificationRules]:
      "Incidents > the chat workspace's page (its notification rules)",
    // A connection or a rule's channel that refuses posts (#12939).
    [SetupHealthFix.WorkspaceConnection]:
      "Project Settings > Workspace > Slack or Microsoft Teams, where it is connected again",
    [SetupHealthFix.ProjectWorkspaceNotificationRules]:
      "Project Settings > Workspace > Notification Rules",
    [SetupHealthFix.TelemetryIngestionKey]:
      "Project Settings > Telemetry & APM > Ingestion Keys, the key's own page",
    // An owner no Created email reaches (#9371), where the card links it.
    [SetupHealthFix.TeamMembers]: "the team's Members page",
    [SetupHealthFix.NetworkDeviceOwners]: "the network device's Owners page",
    [SetupHealthFix.IncidentOwnerRules]: "Incidents > Rules > Owner Rules",
    [SetupHealthFix.AlertOwnerRules]: "Alerts > Rules > Owner Rules",
    [SetupHealthFix.ProbeOverview]:
      "Monitors > Settings > Custom Probes (the probe's page)",
    [SetupHealthFix.RunnerOverview]: "Runbooks > Runners (the runner's page)",
    [SetupHealthFix.HostOverview]: "Hosts (the host's page)",
    [SetupHealthFix.KubernetesClusterOverview]:
      "Kubernetes (the cluster's page)",
    [SetupHealthFix.DockerHostOverview]: "Docker (the Docker host's page)",
    [SetupHealthFix.CloudConnect]: "Cloud > Connect",
    [SetupHealthFix.SecurityEventConnections]: "Security > Connections",
    [SetupHealthFix.DataBiConnections]: "Data & BI > Connections",
    [SetupHealthFix.Fleet]: "Inventory > Fleet",
    [SetupHealthFix.HostRecommendations]:
      "Hosts (the host's Recommendations page)",
    [SetupHealthFix.KubernetesClusterRecommendations]:
      "Kubernetes (the cluster's Recommendations page)",
    [SetupHealthFix.DockerHostRecommendations]:
      "Docker (the Docker host's Recommendations page)",
  };

function findingForLlm(finding: SetupHealthFinding): JSONObject {
  return {
    level: finding.level,
    check: finding.check,
    finding: finding.sentence,
    fixedOn: SETUP_HEALTH_FIX_PAGES[finding.fix],
  };
}

export const GetSetupHealthTool: ObservabilityTool = {
  name: GET_SETUP_HEALTH_TOOL_NAME,
  description:
    "This project's Setup health: what in its setup would stop the right people from being told when something breaks - a monitor that pages nobody, alerts while only incidents have on-call rules, an on-call policy nothing runs or that reaches nobody, a responder who cannot be paged, SMS or calls switched off, an empty balance, a server that cannot send email, the project's own Twilio config or mail server failing, a Slack or Microsoft Teams connection or a notification rule's channel that refuses OneUptime's posts, a schedule with nobody on call, an owner the Created email of an incident or alert cannot reach (someone who left the project, a team with nobody in it, a team of another project), a status page that shows no monitor, a custom domain whose CNAME or SSL certificate keeps its status page, dashboard, or form from opening, an ingestion key no data has arrived with - worst first, each with the page that fixes it. Answers \"is my setup OK?\" and \"why was nobody paged?\". Levels: pages_will_not_arrive, worth_fixing, suggestion. Findings the team dismissed on purpose are left out unless includeDismissed is true. The citation of this result opens the Setup Health page: cite it when you answer from it.",
  inputSchema: {
    type: "object",
    properties: {
      includeDismissed: {
        type: "boolean",
        description:
          "Also list the findings the team dismissed on purpose, with their reasons.",
      },
    },
  },
  requiredPermissions: SETUP_HEALTH_TOOL_PERMISSIONS,
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const answer: SetupHealthAnswer = await SetupHealthService.getForCaller({
      projectId: ctx.projectId,
      props: ctx.props,
    });

    const includeDismissed: boolean = Boolean(
      ToolArgs.getBoolean(args, "includeDismissed"),
    );

    const findings: Array<SetupHealthFinding> = answer.findings.slice(
      0,
      MAX_SETUP_HEALTH_FINDINGS_FOR_LLM,
    );

    const data: JSONObject = {
      counts: {
        pagesWillNotArrive: answer.counts.pagesWillNotArrive,
        worthFixing: answer.counts.worthFixing,
        suggestion: answer.counts.suggestion,
        dismissed: answer.dismissed.length,
      },
      monitorsChecked: answer.monitorCount,
      checkedAt: answer.checkedAt,
      findings: findings.map(findingForLlm),
      ...(answer.findings.length === 0
        ? { summary: "Nothing to fix: no finding of any level." }
        : {}),
      ...(includeDismissed
        ? {
            dismissed: answer.dismissed.map(
              (item: DismissedSetupHealthFinding): JSONObject => {
                return {
                  ...findingForLlm(item.finding),
                  dismissedBecause:
                    item.dismissal.reason || "(no reason given)",
                };
              },
            ),
          }
        : {}),
    };

    return {
      dataForLlm: JSON.stringify(data, null, 1),
      rowCount: answer.findings.length,
      // In the reader's language (issue #8311).
      ...citationSentence(AI_TOOL_CITATIONS.setupHealth),
      citationTarget: {
        type: AIChatCitationTargetType.DashboardPage,
        params: { path: SETUP_HEALTH_DASHBOARD_PATH, title: "Setup Health" },
      },
      redactionCount: 0,
      isTruncated: answer.findings.length > findings.length,
    };
  },
};
