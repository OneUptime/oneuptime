import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import VideoCallProvider, {
  getVideoCallNoun,
} from "../../../Types/VideoCall/VideoCallProvider";
import {
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
} from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import type { MessageBlocksByWorkspaceType } from "../../Services/WorkspaceNotificationRuleService";
import VideoCallMessages from "../VideoCall/VideoCallMessages";
import SlackActionType from "../Workspace/Slack/Actions/ActionTypes";

const ADD_NOTE_BUTTON_TITLE: string = "📄 Add Note";
const VIEW_INCIDENT_BUTTON_TITLE: string = "🔗 View Incident";

/*
 * Builds the incident feed item and workspace check-in card for an open
 * incident reminder: status, severity, open duration, affected resources,
 * the latest public or internal note (or a prompt when no update has been
 * posted yet), any active incident bridge / video call link, an optional
 * custom prompt from the reminder rule, and interactive Join call / Add Note /
 * View Incident buttons for Slack and Microsoft Teams.
 *
 * Every user-supplied value is placed via `mdText` / `FeedMarkdown`, and
 * unbounded fields (notes, affected resources, custom messages) are bounded
 * with simple string slices rather than backtracking regular expressions so
 * megabyte-long notes stay linear-time and fit within chat size limits.
 */

export interface IncidentReminderLatestNote {
  note: string;
  postedAt: Date;
  isPublic: boolean;
}

export interface IncidentReminderVideoCall {
  provider: VideoCallProvider;
  joinUrl: string;
  title?: string | undefined;
}

export interface IncidentReminderMessageInput {
  incidentId: ObjectID;
  incidentNumberDisplay: string;
  incidentTitle: string;
  incidentViewLink: string;
  currentStateName: string;
  severityName?: string | undefined;
  openDuration: string;
  resourcesAffected?: string | undefined;
  latestNote?: IncidentReminderLatestNote | null | undefined;
  now: Date;
  videoCalls?: Array<IncidentReminderVideoCall> | undefined;
  reminderMessage?: string | undefined;
  notifiedOwners: boolean;
}

export interface BuiltIncidentReminderMessage {
  feedInfoInMarkdown: string;
  appendMessageBlocks: Array<MessageBlocksByWorkspaceType>;
}

const MAX_RESOURCES_LENGTH: number = 300;
const MAX_NOTE_SNIPPET_LENGTH: number = 500;
const MAX_CUSTOM_MESSAGE_LENGTH: number = 1000;
const MAX_JOIN_BUTTONS: number = 3;

function truncateWithEllipsis(text: string, maxLength: number): string {
  const trimmed: string = text.trim();

  if (trimmed.length <= maxLength) {
    return trimmed;
  }

  return `${trimmed.slice(0, maxLength - 1).trimEnd()}…`;
}

function tryParseUrl(raw: string): URL | null {
  const trimmed: string = raw.trim();

  if (!trimmed) {
    return null;
  }

  try {
    return URL.fromString(trimmed);
  } catch {
    return null;
  }
}

function formatNoteAge(postedAt: Date, now: Date): string {
  const diffSeconds: number = Math.max(
    0,
    OneUptimeDate.getDifferenceInSeconds(now, postedAt),
  );

  if (diffSeconds < 60) {
    return "just now";
  }

  const diffMinutes: number = Math.floor(diffSeconds / 60);

  if (diffMinutes === 1) {
    return "1 minute ago";
  }

  if (diffMinutes < 60) {
    return `${diffMinutes} minutes ago`;
  }

  const hours: number = Math.floor(diffMinutes / 60);
  const remainingMinutes: number = diffMinutes % 60;

  if (hours < 24) {
    const hourWord: string = hours === 1 ? "hour" : "hours";

    if (remainingMinutes === 0) {
      return `${hours} ${hourWord} ago`;
    }

    const minuteWord: string = remainingMinutes === 1 ? "minute" : "minutes";
    return `${hours} ${hourWord} ${remainingMinutes} ${minuteWord} ago`;
  }

  const days: number = Math.floor(hours / 24);
  const dayWord: string = days === 1 ? "day" : "days";
  return `${days} ${dayWord} ago`;
}

function dedupeVideoCalls(
  calls: Array<IncidentReminderVideoCall> | undefined,
): Array<IncidentReminderVideoCall> {
  if (!calls || calls.length === 0) {
    return [];
  }

  const seen: Set<string> = new Set<string>();
  const unique: Array<IncidentReminderVideoCall> = [];

  for (const call of calls) {
    const url: string = (call.joinUrl || "").trim();

    if (!url || seen.has(url)) {
      continue;
    }

    seen.add(url);
    unique.push({
      provider: call.provider,
      joinUrl: url,
      title: call.title,
    });
  }

  return unique;
}

function getBridgeLabel(call: IncidentReminderVideoCall): string {
  if (call.provider === VideoCallProvider.CustomLink && call.title?.trim()) {
    return call.title.trim();
  }

  return getVideoCallNoun(call.provider);
}

export default class IncidentReminderMessage {
  public static build(
    input: IncidentReminderMessageInput,
  ): BuiltIncidentReminderMessage {
    const parts: Array<MarkdownText> = [];
    const incidentRef: MarkdownText = mdText`[Incident ${input.incidentNumberDisplay}](${input.incidentViewLink})`;
    const title: string = (input.incidentTitle || "").trim();

    const headline: MarkdownText = input.notifiedOwners
      ? title
        ? mdText`🔔 **Reminder sent to owners of ${incidentRef}**: **${title}**`
        : mdText`🔔 **Reminder sent to owners of ${incidentRef}**`
      : title
        ? mdText`🔔 **Incident status check-in for ${incidentRef}**: **${title}**`
        : mdText`🔔 **Incident status check-in for ${incidentRef}**`;

    parts.push(headline);

    const severityName: string = (input.severityName || "").trim();
    const statusLine: MarkdownText = severityName
      ? mdText`This incident is still **${input.currentStateName}** (**${severityName}**) and has been open for **${input.openDuration}**.`
      : mdText`This incident is still **${input.currentStateName}** and has been open for **${input.openDuration}**.`;

    parts.push(statusLine);

    const resourcesText: string = truncateWithEllipsis(
      input.resourcesAffected || "",
      MAX_RESOURCES_LENGTH,
    );

    if (resourcesText) {
      parts.push(mdText`🌎 **Affected Resources**: ${resourcesText}`);
    }

    if (input.latestNote && input.latestNote.note.trim()) {
      const noteKindLabel: string = input.latestNote.isPublic
        ? "Public note"
        : "Internal note";
      const ageText: string = formatNoteAge(
        input.latestNote.postedAt,
        input.now,
      );
      const snippet: string = truncateWithEllipsis(
        input.latestNote.note,
        MAX_NOTE_SNIPPET_LENGTH,
      );

      parts.push(
        mdText`📝 **Latest Update** (${noteKindLabel}, ${ageText}):\n${FeedMarkdown.asMarkdown(snippet)}`,
      );
    } else {
      parts.push(
        mdText`📝 **Latest Update**: No updates posted yet — please share the latest status.`,
      );
    }

    const uniqueCalls: Array<IncidentReminderVideoCall> = dedupeVideoCalls(
      input.videoCalls,
    );

    for (const call of uniqueCalls) {
      const joinLinkWords: string =
        call.provider === VideoCallProvider.SlackHuddle
          ? "Join the huddle"
          : "Join the call";
      const bridgeLabel: string = getBridgeLabel(call);

      parts.push(
        mdText`📞 **Incident Bridge** (${bridgeLabel}): **[${joinLinkWords}](${call.joinUrl})**`,
      );
    }

    const customMessage: string = truncateWithEllipsis(
      input.reminderMessage || "",
      MAX_CUSTOM_MESSAGE_LENGTH,
    );

    if (customMessage) {
      parts.push(FeedMarkdown.asMarkdown(customMessage));
    }

    return {
      feedInfoInMarkdown: FeedMarkdown.join(parts, "\n\n").toString(),
      appendMessageBlocks: IncidentReminderMessage.getActionBlocks({
        incidentId: input.incidentId,
        incidentViewLink: input.incidentViewLink,
        videoCalls: uniqueCalls,
      }),
    };
  }

  public static getActionBlocks(data: {
    incidentId: ObjectID;
    incidentViewLink: string;
    videoCalls: Array<IncidentReminderVideoCall>;
  }): Array<MessageBlocksByWorkspaceType> {
    const buttons: Array<WorkspaceMessagePayloadButton> = [];

    for (const call of data.videoCalls.slice(0, MAX_JOIN_BUTTONS)) {
      const parsedUrl: URL | null = tryParseUrl(call.joinUrl);

      if (!parsedUrl) {
        continue;
      }

      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: VideoCallMessages.getJoinButtonTitle(call.provider),
        url: parsedUrl,
        value: "",
        actionId: SlackActionType.JoinVideoCall,
        ...(buttons.length === 0 ? { isPrimary: true } : {}),
      });
    }

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: ADD_NOTE_BUTTON_TITLE,
      value: data.incidentId.toString(),
      actionId: SlackActionType.ViewAddIncidentNote,
    });

    const parsedIncidentUrl: URL | null = tryParseUrl(data.incidentViewLink);

    if (parsedIncidentUrl) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: VIEW_INCIDENT_BUTTON_TITLE,
        url: parsedIncidentUrl,
        value: data.incidentId.toString(),
        actionId: SlackActionType.ViewIncident,
      });
    }

    const buttonBlock: WorkspacePayloadButtons = {
      _type: "WorkspacePayloadButtons",
      buttons: buttons,
    };

    return [WorkspaceType.Slack, WorkspaceType.MicrosoftTeams].map(
      (workspaceType: WorkspaceType): MessageBlocksByWorkspaceType => {
        return {
          workspaceType: workspaceType,
          messageBlocks: [buttonBlock],
        };
      },
    );
  }
}
