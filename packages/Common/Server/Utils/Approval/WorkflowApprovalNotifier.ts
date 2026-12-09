import WorkspaceProjectAuthToken, {
  MicrosoftTeamsMiscData,
} from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import {
  UnifiedApprovalEngine,
  UnifiedApprovalItem,
  UnifiedApprovalSubjectType,
  buildUnifiedApprovalId,
} from "../../../Types/Approval/UnifiedApproval";
import Email from "../../../Types/Email";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { MAX_WORKFLOW_APPROVAL_NOTIFY_CHANNELS } from "../../../Types/Workflow/Components/Approval";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { DashboardClientUrl } from "../../EnvironmentConfig";
import MailService from "../../Services/MailService";
import WorkspaceProjectAuthTokenService from "../../Services/WorkspaceProjectAuthTokenService";
import logger from "../Logger";
import MattermostUtil from "../Workspace/Mattermost/Mattermost";
import MattermostConnection, {
  MattermostConnectionData,
} from "../Workspace/Mattermost/MattermostConnection";
import MicrosoftTeamsUtil from "../Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackUtil from "../Workspace/Slack/Slack";
import UnifiedApprovalCardBuilder, {
  MattermostApprovalCard,
  SlackApprovalCard,
  TeamsAdaptiveCard,
} from "../Workspace/UnifiedApprovalCardBuilder";
import { WorkspaceChannel } from "../Workspace/WorkspaceBase";
import { WorkflowApprovalRecord } from "./WorkflowApprovalStore";

/*
 * OPTIONAL CROSS-CHANNEL NOTIFICATION DISPATCHER FOR WORKFLOW APPROVALS.
 *
 * Parses comma-separated or JSON-array `notify-channels` specifications
 * (slack:#channel, teams:<channelId>, mattermost:#channel, email:<address>),
 * builds canonical signed interactive cards via UnifiedApprovalCardBuilder,
 * and delivers best-effort without leaking secrets or failing the approval
 * creation if an individual channel is unreachable.
 */

export type WorkflowApprovalNotifyChannelKind =
  | "slack"
  | "teams"
  | "mattermost"
  | "email";

export interface WorkflowApprovalNotifyTarget {
  kind: WorkflowApprovalNotifyChannelKind;
  target: string;
  raw: string;
}

export interface WorkflowApprovalNotificationResult {
  delivered: Array<string>;
  failed: Array<{ target: string; error: string }>;
}

export interface WorkflowApprovalNotificationTransport {
  sendSlackCard(data: {
    projectId: ObjectID;
    channel: string;
    card: SlackApprovalCard;
  }): Promise<void>;
  sendTeamsCard(data: {
    projectId: ObjectID;
    channel: string;
    card: TeamsAdaptiveCard;
  }): Promise<void>;
  sendMattermostCard(data: {
    projectId: ObjectID;
    channel: string;
    card: MattermostApprovalCard;
  }): Promise<void>;
  sendEmail(data: {
    projectId: ObjectID;
    toEmail: Email;
    subject: string;
    message: string;
  }): Promise<void>;
}

const SLACK_CHANNEL_ID_PATTERN: RegExp = /^[CGD][A-Z0-9]{7,}$/i;

export function parseWorkflowApprovalNotifyTargets(
  rawValue: unknown,
): Array<WorkflowApprovalNotifyTarget> {
  if (rawValue === undefined || rawValue === null || rawValue === "") {
    return [];
  }

  let entries: Array<string> = [];

  if (Array.isArray(rawValue)) {
    entries = rawValue
      .filter((item: unknown): item is string => {
        return typeof item === "string";
      })
      .map((item: string): string => {
        return item.trim();
      });
  } else if (typeof rawValue === "string") {
    const trimmed: string = rawValue.trim();

    if (!trimmed) {
      return [];
    }

    if (trimmed.startsWith("[")) {
      try {
        const parsed: unknown = JSON.parse(trimmed);

        if (Array.isArray(parsed)) {
          entries = parsed
            .filter((item: unknown): item is string => {
              return typeof item === "string";
            })
            .map((item: string): string => {
              return item.trim();
            });
        }
      } catch {
        entries = trimmed.split(",").map((part: string): string => {
          return part.trim();
        });
      }
    } else {
      entries = trimmed.split(",").map((part: string): string => {
        return part.trim();
      });
    }
  }

  const seen: Set<string> = new Set();
  const targets: Array<WorkflowApprovalNotifyTarget> = [];

  for (const raw of entries) {
    if (!raw || targets.length >= MAX_WORKFLOW_APPROVAL_NOTIFY_CHANNELS) {
      continue;
    }

    const colonIndex: number = raw.indexOf(":");
    let kind: WorkflowApprovalNotifyChannelKind | null = null;
    let target: string = "";

    if (colonIndex > 0) {
      const prefix: string = raw.slice(0, colonIndex).trim().toLowerCase();
      target = raw.slice(colonIndex + 1).trim();

      if (prefix === "slack") {
        kind = "slack";
      } else if (
        prefix === "teams" ||
        prefix === "msteams" ||
        prefix === "microsoft-teams"
      ) {
        kind = "teams";
      } else if (prefix === "mattermost" || prefix === "mm") {
        kind = "mattermost";
      } else if (prefix === "email" || prefix === "mail") {
        kind = "email";
      }
    } else if (Email.isValid(raw)) {
      kind = "email";
      target = raw;
    } else if (raw.startsWith("#")) {
      kind = "slack";
      target = raw;
    }

    if (!kind || !target) {
      continue;
    }

    const dedupeKey: string = `${kind}:${target.toLowerCase()}`;

    if (seen.has(dedupeKey)) {
      continue;
    }

    seen.add(dedupeKey);
    targets.push({ kind, target, raw: `${kind}:${target}` });
  }

  return targets;
}

export function buildApprovalItemFromRecord(
  record: WorkflowApprovalRecord,
): UnifiedApprovalItem {
  return {
    id: buildUnifiedApprovalId(
      UnifiedApprovalEngine.Workflow,
      record.approvalId,
    ),
    engine: UnifiedApprovalEngine.Workflow,
    sourceRecordId: record.approvalId,
    projectId: record.projectId,
    title: record.title,
    summary: record.summary,
    riskLevel: record.riskLevel,
    status: record.status,
    requiredApprovals: record.requiredApprovals,
    receivedApprovals: record.receivedApprovals,
    approverUserIds: [...record.approverUserIds],
    ...(record.requestedByUserId
      ? { requestedByUserId: record.requestedByUserId }
      : {}),
    planFingerprint: record.planFingerprint,
    createdAt: record.createdAt,
    expiresAt: record.expiresAt,
    subjectType: UnifiedApprovalSubjectType.Workflow,
    subjectId: record.workflowId,
    ...(record.workflowName ? { subjectName: record.workflowName } : {}),
    ...(record.actionPreview ? { actionPreview: record.actionPreview } : {}),
    ...(record.deepLinkPath ? { deepLinkPath: record.deepLinkPath } : {}),
    canCurrentUserApprove: true,
    enforceSeparationOfDuties: record.enforceSeparationOfDuties,
    separationOfDutiesAppliesToDismiss: false,
    requiresPlanFingerprint: false,
    requiresDismissReason: false,
  };
}

export class DefaultWorkflowApprovalNotificationTransport
  implements WorkflowApprovalNotificationTransport
{
  public async sendSlackCard(data: {
    projectId: ObjectID;
    channel: string;
    card: SlackApprovalCard;
  }): Promise<void> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.Slack,
      });

    if (!projectAuth || !projectAuth.authToken) {
      throw new Error("Slack is not connected for this project.");
    }

    const stripped: string = data.channel.replace(/^#/, "").trim();
    let workspaceChannel: WorkspaceChannel;

    if (SLACK_CHANNEL_ID_PATTERN.test(stripped)) {
      workspaceChannel = {
        id: stripped,
        name: stripped,
        workspaceType: WorkspaceType.Slack,
      };
    } else {
      workspaceChannel = await SlackUtil.getWorkspaceChannelFromChannelName({
        authToken: projectAuth.authToken,
        channelName: stripped,
        projectId: data.projectId,
      });
    }

    await SlackUtil.sendPayloadBlocksToChannel({
      authToken: projectAuth.authToken,
      workspaceChannel,
      blocks: data.card.blocks,
      text: data.card.text,
    });
  }

  public async sendTeamsCard(data: {
    projectId: ObjectID;
    channel: string;
    card: TeamsAdaptiveCard;
  }): Promise<void> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth || !projectAuth.authToken) {
      throw new Error("Microsoft Teams is not connected for this project.");
    }

    const miscData: MicrosoftTeamsMiscData | undefined =
      projectAuth.miscData as MicrosoftTeamsMiscData | undefined;
    const teamId: string = miscData?.teamId || "";

    if (!teamId) {
      throw new Error(
        "Microsoft Teams connection is missing a default team ID.",
      );
    }

    const trimmed: string = data.channel.trim();
    const isChannelId: boolean = trimmed.includes("@thread.");
    const workspaceChannel: WorkspaceChannel = isChannelId
      ? {
          id: trimmed,
          name: trimmed,
          workspaceType: WorkspaceType.MicrosoftTeams,
        }
      : await MicrosoftTeamsUtil.getWorkspaceChannelFromChannelName({
          authToken: projectAuth.authToken,
          channelName: trimmed.replace(/^#/, ""),
          projectId: data.projectId,
          teamId,
        });

    await MicrosoftTeamsUtil.sendAdaptiveCardToChannel({
      authToken: projectAuth.authToken,
      teamId,
      workspaceChannel,
      adaptiveCard: data.card as unknown as JSONObject,
      projectId: data.projectId,
      summary: data.card.fallbackText,
    });
  }

  public async sendMattermostCard(data: {
    projectId: ObjectID;
    channel: string;
    card: MattermostApprovalCard;
  }): Promise<void> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.Mattermost,
      });

    if (!projectAuth || !projectAuth.authToken) {
      throw new Error("Mattermost is not connected for this project.");
    }

    const connection: MattermostConnectionData =
      MattermostConnection.fromAuthToken(projectAuth.authToken);
    const trimmed: string = data.channel.replace(/^#/, "").trim();
    let channelId: string = trimmed;

    if (!MattermostConnection.isMattermostId(trimmed)) {
      const teamId: string | undefined =
        (projectAuth.miscData as JSONObject | undefined)?.[
          "teamId"
        ]?.toString() || undefined;

      const found: { id?: string } | null =
        await MattermostUtil.findChannelByName({
          authToken: projectAuth.authToken,
          channelName: trimmed,
          ...(teamId ? { teamId } : {}),
        });

      if (!found || !found.id) {
        throw new Error(`Mattermost channel "${trimmed}" was not found.`);
      }

      channelId = found.id;
    }

    await MattermostUtil.callServer<JSONObject>({
      serverUrl: connection.serverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.POST,
      path: "/api/v4/posts",
      body: {
        channel_id: channelId,
        message: data.card.text,
        props: data.card.props as unknown as JSONObject,
      },
    });
  }

  public async sendEmail(data: {
    projectId: ObjectID;
    toEmail: Email;
    subject: string;
    message: string;
  }): Promise<void> {
    await MailService.sendMail(
      {
        toEmail: data.toEmail,
        templateType: EmailTemplateType.SimpleMessage,
        vars: {
          subject: data.subject,
          message: data.message,
        },
        subject: data.subject,
        isSubjectLiteral: true,
      },
      {
        projectId: data.projectId,
      },
    );
  }
}

export default class WorkflowApprovalNotifier {
  private static readonly defaultTransport: WorkflowApprovalNotificationTransport =
    new DefaultWorkflowApprovalNotificationTransport();

  public static async notifyChannels(data: {
    record: WorkflowApprovalRecord;
    notifyChannelsRaw: unknown;
    transport?: WorkflowApprovalNotificationTransport | undefined;
    dashboardBaseUrl?: string | undefined;
  }): Promise<WorkflowApprovalNotificationResult> {
    const targets: Array<WorkflowApprovalNotifyTarget> =
      parseWorkflowApprovalNotifyTargets(data.notifyChannelsRaw);

    if (targets.length === 0) {
      return { delivered: [], failed: [] };
    }

    const transport: WorkflowApprovalNotificationTransport =
      data.transport || WorkflowApprovalNotifier.defaultTransport;
    const projectId: ObjectID = new ObjectID(data.record.projectId);
    const approvalItem: UnifiedApprovalItem = buildApprovalItemFromRecord(
      data.record,
    );
    const dashboardBaseUrl: string | undefined =
      data.dashboardBaseUrl ??
      (DashboardClientUrl ? DashboardClientUrl.toString() : undefined);

    const delivered: Array<string> = [];
    const failed: Array<{ target: string; error: string }> = [];

    for (const target of targets) {
      try {
        if (target.kind === "slack") {
          const card: SlackApprovalCard =
            UnifiedApprovalCardBuilder.buildSlackCard(approvalItem, {
              dashboardBaseUrl,
            });
          await transport.sendSlackCard({
            projectId,
            channel: target.target,
            card,
          });
          delivered.push(target.raw);
        } else if (target.kind === "teams") {
          const card: TeamsAdaptiveCard =
            UnifiedApprovalCardBuilder.buildTeamsCard(approvalItem, {
              dashboardBaseUrl,
            });
          await transport.sendTeamsCard({
            projectId,
            channel: target.target,
            card,
          });
          delivered.push(target.raw);
        } else if (target.kind === "mattermost") {
          const card: MattermostApprovalCard =
            UnifiedApprovalCardBuilder.buildMattermostCard(approvalItem, {
              dashboardBaseUrl,
            });
          await transport.sendMattermostCard({
            projectId,
            channel: target.target,
            card,
          });
          delivered.push(target.raw);
        } else if (target.kind === "email") {
          if (!Email.isValid(target.target)) {
            throw new Error(`Invalid email address "${target.target}".`);
          }

          const toEmail: Email = new Email(target.target);
          const subject: string = `[${data.record.riskLevel} Risk Approval] ${data.record.title}`;
          const lines: Array<string> = [
            `A workflow is waiting for your approval: ${data.record.title}`,
            "",
            data.record.summary,
            "",
            `Risk Level: ${data.record.riskLevel}`,
            `Required Approvals: ${data.record.requiredApprovals}`,
            `Expires At: ${data.record.expiresAt}`,
            `Plan Fingerprint: ${data.record.planFingerprint}`,
          ];

          if (data.record.actionPreview) {
            lines.push("", `Action Preview:\n${data.record.actionPreview}`);
          }

          if (dashboardBaseUrl && data.record.deepLinkPath) {
            const origin: string = dashboardBaseUrl.replace(/\/+$/, "");
            lines.push(
              "",
              `Review in OneUptime: ${origin}${data.record.deepLinkPath}`,
            );
          }

          await transport.sendEmail({
            projectId,
            toEmail,
            subject,
            message: lines.join("\n"),
          });
          delivered.push(target.raw);
        }
      } catch (error) {
        const message: string =
          error instanceof Error ? error.message : String(error);
        logger.warn(
          `WorkflowApprovalNotifier: failed to notify ${target.raw}: ${message}`,
          { projectId: data.record.projectId },
        );
        failed.push({ target: target.raw, error: message });
      }
    }

    return { delivered, failed };
  }
}
