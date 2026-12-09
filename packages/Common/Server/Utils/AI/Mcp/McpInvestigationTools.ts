import Alert from "../../../../Models/DatabaseModels/Alert";
import AutoRemediationRule from "../../../../Models/DatabaseModels/AutoRemediationRule";
import ExternalMcpServer from "../../../../Models/DatabaseModels/ExternalMcpServer";
import Incident from "../../../../Models/DatabaseModels/Incident";
import {
  EVERY_EXTERNAL_MCP_SERVER,
  ExternalMcpServerAllowance,
  allowsAnyExternalMcpServer,
  getExternalMcpServerAllowance,
} from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerAllowance";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import ObjectID from "../../../../Types/ObjectID";
import AlertService from "../../../Services/AlertService";
import AutoRemediationRuleService from "../../../Services/AutoRemediationRuleService";
import ExternalMcpServerService from "../../../Services/ExternalMcpServerService";
import IncidentService from "../../../Services/IncidentService";
import logger from "../../Logger";
import { ObservabilityAssistantExtraTool } from "../Chat/ObservabilityAssistant";
import ToolOutputPager from "../Chat/ToolOutputPager";
import InvestigationRules from "../SRE/InvestigationRules";
import McpRunToolkit from "./McpRunToolkit";

/*
 * THE EXTERNAL MCP SERVERS AN INVESTIGATION MAY USE, as a toolkit for its
 * run: the project's servers that are on and that the investigation rules
 * matching the incident (or alert) allow - all of them with no rule, with
 * a matching rule that names none, or with no matching rule at all (only a
 * person starts that investigation) (InvestigationRules,
 * ExternalMcpServerAllowance). Only their tools that read - the ones their
 * server marks read-only: an investigation never changes anything, and has
 * nobody to ask (McpRunToolkit, purpose "investigation"). A responder who
 * wants another tool asks in the incident's conversation, which asks them
 * before it runs it (ChatMcpAccess).
 *
 * Enrichment only, like every other tool an investigation is handed: a
 * failure to read the rules, the subject or the servers leaves the run
 * with OneUptime's own data (null), never fails it.
 */

// What an investigation rule matches an incident on (as the gate reads it).
const INCIDENT_RULE_SELECT: {
  title: true;
  description: true;
  incidentSeverityId: true;
  labels: { _id: true };
  monitors: { _id: true };
} = {
  title: true,
  description: true,
  incidentSeverityId: true,
  labels: { _id: true },
  monitors: { _id: true },
};

// What an investigation rule matches an alert on (as the gate reads it).
const ALERT_RULE_SELECT: {
  title: true;
  description: true;
  alertSeverityId: true;
  labels: { _id: true };
  monitorId: true;
} = {
  title: true,
  description: true,
  alertSeverityId: true,
  labels: { _id: true },
  monitorId: true,
};

// What a runbook AI step gets of the project's external MCP servers.
export interface RunbookMcpTools {
  extraTools: Array<ObservabilityAssistantExtraTool>;
  instructions: string;
  // Ends every session the step opened on the servers. Never throws.
  close: () => Promise<void>;
}

const EXTERNAL_MCP_SERVERS_HEADING: string = "# External MCP servers";

export default class McpInvestigationTools {
  public static async forIncident(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    aiRunId: ObjectID;
    outputPager: ToolOutputPager;
    runDeadlineAtMs?: number | undefined;
  }): Promise<McpRunToolkit | null> {
    try {
      const incident: Incident | null = await IncidentService.findOneById({
        id: data.incidentId,
        select: INCIDENT_RULE_SELECT,
        props: { isRoot: true },
      });

      if (!incident) {
        return null;
      }

      const allowance: ExternalMcpServerAllowance =
        await InvestigationRules.getIncidentMcpServerAllowance({
          projectId: data.projectId,
          incident,
        });

      return await this.buildToolkit({ ...data, allowance });
    } catch (error) {
      logger.error(
        `AI: could not offer external MCP servers for incident ${data.incidentId.toString()}; investigating it without them: ${error}`,
      );
      return null;
    }
  }

  public static async forAlert(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    aiRunId: ObjectID;
    outputPager: ToolOutputPager;
    runDeadlineAtMs?: number | undefined;
  }): Promise<McpRunToolkit | null> {
    try {
      const alert: Alert | null = await AlertService.findOneById({
        id: data.alertId,
        select: ALERT_RULE_SELECT,
        props: { isRoot: true },
      });

      if (!alert) {
        return null;
      }

      const allowance: ExternalMcpServerAllowance =
        await InvestigationRules.getAlertMcpServerAllowance({
          projectId: data.projectId,
          alert,
        });

      return await this.buildToolkit({ ...data, allowance });
    } catch (error) {
      logger.error(
        `AI: could not offer external MCP servers for alert ${data.alertId.toString()}; investigating it without them: ${error}`,
      );
      return null;
    }
  }

  /*
   * A security case's triage (SecurityCaseTriageRunner): every server of
   * the project that is on - no investigation rule names servers for
   * security cases - and, as for every investigation, only their tools that
   * read. A threat intel or EDR server a team connected is exactly what a
   * triage should be able to ask.
   */
  public static async forSecurityCase(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    aiRunId: ObjectID;
    outputPager: ToolOutputPager;
    runDeadlineAtMs?: number | undefined;
  }): Promise<McpRunToolkit | null> {
    try {
      return await this.buildToolkit({
        projectId: data.projectId,
        aiRunId: data.aiRunId,
        outputPager: data.outputPager,
        runDeadlineAtMs: data.runDeadlineAtMs,
        allowance: EVERY_EXTERNAL_MCP_SERVER,
      });
    } catch (error) {
      logger.error(
        `AI: could not offer external MCP servers for security case ${data.securityCaseId.toString()}; triaging it without them: ${error}`,
      );
      return null;
    }
  }

  /*
   * A telemetry problem's investigation - the triage of slow code OneUptime
   * found (Types/AI/TelemetryAi): the servers its lane's AI rules allow for
   * it (all of them with no rule, or a matching rule that names none), and
   * only their tools that read.
   */
  public static async forTelemetryProblem(data: {
    projectId: ObjectID;
    insightId: ObjectID;
    aiRunId: ObjectID;
    outputPager: ToolOutputPager;
    runDeadlineAtMs?: number | undefined;
    allowance: ExternalMcpServerAllowance;
  }): Promise<McpRunToolkit | null> {
    try {
      return await this.buildToolkit({
        projectId: data.projectId,
        aiRunId: data.aiRunId,
        outputPager: data.outputPager,
        runDeadlineAtMs: data.runDeadlineAtMs,
        allowance: data.allowance,
      });
    } catch (error) {
      logger.error(
        `AI: could not offer external MCP servers for insight ${data.insightId.toString()}; investigating it without them: ${error}`,
      );
      return null;
    }
  }

  /*
   * A remediation planning or command-composition run (RemediationPlanRunner,
   * RemediationExecutionRunner): read-only access to the external MCP servers
   * allowed by the rule that started the fix (AutoRemediationRule.externalMcpServers),
   * or every enabled server of the project when no rule started the round
   * (cluster/host round, or project default with no rule). Mirrors
   * RemediationCodeRepositories.forRule: fails closed (null) if the rule was
   * deleted or cannot be read.
   */
  public static async forRemediationRule(data: {
    projectId: ObjectID;
    autoRemediationRuleId?: ObjectID | null | undefined;
    aiRunId: ObjectID;
    outputPager: ToolOutputPager;
    runDeadlineAtMs?: number | undefined;
  }): Promise<McpRunToolkit | null> {
    try {
      let allowance: ExternalMcpServerAllowance = EVERY_EXTERNAL_MCP_SERVER;

      if (data.autoRemediationRuleId) {
        const rule: AutoRemediationRule | null =
          await AutoRemediationRuleService.findOneBy({
            query: {
              _id: data.autoRemediationRuleId.toString(),
              projectId: data.projectId,
            },
            select: {
              _id: true,
              externalMcpServers: { _id: true },
            },
            props: { isRoot: true },
          });

        if (!rule) {
          return null;
        }

        allowance = getExternalMcpServerAllowance({
          rulesSetUp: true,
          matchingRules: [rule],
        });
      }

      return await this.buildToolkit({
        projectId: data.projectId,
        aiRunId: data.aiRunId,
        outputPager: data.outputPager,
        runDeadlineAtMs: data.runDeadlineAtMs,
        allowance,
      });
    } catch (error) {
      logger.error(
        `AI: could not offer external MCP servers for remediation rule ${
          data.autoRemediationRuleId?.toString() || "(none)"
        }; continuing without them: ${error}`,
      );
      return null;
    }
  }

  /*
   * A runbook AI step (issue #13147): every enabled external MCP server of
   * the project, read-only only (purpose "runbook"), plus a note naming any
   * servers turned off for OneUptime AI so a prompt asking about one gets an
   * accurate explanation. Returns null when the project has no external MCP
   * servers at all or when reading them fails (enrichment only: never fails
   * the runbook step).
   */
  public static async forRunbookStep(data: {
    projectId: ObjectID;
    outputPager: ToolOutputPager;
    runDeadlineAtMs?: number | undefined;
  }): Promise<RunbookMcpTools | null> {
    try {
      const [onServers, offServers]: [
        Array<ExternalMcpServer>,
        Array<ExternalMcpServer>,
      ] = await Promise.all([
        ExternalMcpServerService.findServersForRun({
          projectId: data.projectId,
          allowance: EVERY_EXTERNAL_MCP_SERVER,
        }),
        ExternalMcpServerService.findBy({
          query: { projectId: data.projectId, isEnabled: false },
          select: { _id: true, name: true, projectId: true },
          limit: LIMIT_MAX,
          skip: 0,
          props: { isRoot: true },
        }),
      ]);

      if (onServers.length === 0 && offServers.length === 0) {
        return null;
      }

      const offLine: string = this.buildTurnedOffLine(offServers);

      const toolkit: McpRunToolkit = new McpRunToolkit({
        projectId: data.projectId,
        servers: onServers,
        purpose: "runbook",
        outputPager: data.outputPager,
        runDeadlineAtMs: data.runDeadlineAtMs,
      });

      if (!toolkit.hasServers()) {
        if (!offLine) {
          return null;
        }

        return {
          extraTools: [],
          instructions: [
            EXTERNAL_MCP_SERVERS_HEADING,
            offLine,
            "You cannot use them: when the step's instructions ask about one, or for one of its tools, say that it is turned off for OneUptime AI, and that a Project Admin can turn it on on the server's page.",
          ].join("\n"),
          close: async (): Promise<void> => {},
        };
      }

      return {
        extraTools: [...toolkit.buildTools(), data.outputPager.buildReadTool()],
        instructions: [toolkit.buildPersonaAddendum(), offLine]
          .filter((section: string): boolean => {
            return section.length > 0;
          })
          .join("\n"),
        close: async (): Promise<void> => {
          await toolkit.close();
        },
      };
    } catch (error) {
      logger.error(
        `AI: could not offer external MCP servers for runbook step in project ${data.projectId.toString()}; running without them: ${error}`,
      );
      return null;
    }
  }

  private static buildTurnedOffLine(servers: Array<ExternalMcpServer>): string {
    const names: Array<string> = servers
      .map((server: ExternalMcpServer): string => {
        return (server.name || "").replace(/\s+/g, " ").trim();
      })
      .filter((name: string): boolean => {
        return name.length > 0;
      });

    if (names.length === 0) {
      return "";
    }

    return `Turned off for OneUptime AI (Let OneUptime AI use this server is off on its page): ${names.join(", ")}.`;
  }

  private static async buildToolkit(data: {
    projectId: ObjectID;
    aiRunId: ObjectID;
    outputPager: ToolOutputPager;
    runDeadlineAtMs?: number | undefined;
    allowance: ExternalMcpServerAllowance;
  }): Promise<McpRunToolkit | null> {
    if (!allowsAnyExternalMcpServer(data.allowance)) {
      return null;
    }

    const servers: Array<ExternalMcpServer> =
      await ExternalMcpServerService.findServersForRun({
        projectId: data.projectId,
        allowance: data.allowance,
      });

    if (servers.length === 0) {
      return null;
    }

    return new McpRunToolkit({
      projectId: data.projectId,
      aiRunId: data.aiRunId,
      servers,
      purpose: "investigation",
      outputPager: data.outputPager,
      runDeadlineAtMs: data.runDeadlineAtMs,
    });
  }
}
