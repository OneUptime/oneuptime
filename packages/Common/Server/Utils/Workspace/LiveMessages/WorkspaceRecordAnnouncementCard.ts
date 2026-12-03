import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
} from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import {
  WorkspaceMessageBlock,
  WorkspacePayloadContext,
} from "../../../../Types/Workspace/WorkspaceMessagePayload";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import PostgresAppInstance from "../../../Infrastructure/PostgresDatabase";
import WorkspaceLiveMessageService from "../../../Services/WorkspaceLiveMessageService";
import { MessageBlocksByWorkspaceType } from "../../../Services/WorkspaceNotificationRuleService";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import AlertWorkspaceMessages from "../WorkspaceMessages/Alert";
import AlertEpisodeWorkspaceMessages from "../WorkspaceMessages/AlertEpisode";
import IncidentWorkspaceMessages from "../WorkspaceMessages/Incident";
import IncidentEpisodeWorkspaceMessages from "../WorkspaceMessages/IncidentEpisode";
import ScheduledMaintenanceWorkspaceMessages from "../WorkspaceMessages/ScheduledMaintenance";
import WorkspaceNotificationText from "../WorkspaceNotificationText";
import WorkspaceLiveMessages from "./WorkspaceLiveMessages";

export interface WorkspaceRecordAnnouncementRefreshInput {
  projectId: ObjectID;
  recordType: WorkspaceLiveMessageAnnouncementRecordType;
  recordId: ObjectID;
  stateName?: string | undefined;
  stateEmoji?: string | undefined;
  isAcknowledged?: boolean | undefined;
  isResolved?: boolean | undefined;
  isOngoing?: boolean | undefined;
  isEnded?: boolean | undefined;
}

/*
 * KEEPS A RECORD'S INITIAL SLACK / MICROSOFT TEAMS / MATTERMOST ANNOUNCEMENT
 * CARD IN SYNC WITH ITS CURRENT STATE.
 *
 * When an incident, alert, episode or scheduled maintenance event is created,
 * its announcement message is kept under
 * WorkspaceLiveMessageKey.forRecordAnnouncement(...). Whenever the record's
 * current state changes (acknowledged, resolved, ongoing, completed, or
 * reopened), this helper edits every kept copy in place:
 *
 *   - Keeps the original announcement lead blocks intact;
 *   - Shows a crisp current-state context line above the action buttons;
 *   - Promotes the next logical action to primary (`Resolve` once
 *     acknowledged, `Mark as Completed` once ongoing) and hides stale
 *     actions (`Acknowledge` once acknowledged, both once resolved).
 *
 * Never throws: a channel that cannot be edited still has the state-change
 * feed post, and the state transition itself is never blocked or failed.
 */
export default class WorkspaceRecordAnnouncementCard {
  public static getLiveMessageKey(
    recordType: WorkspaceLiveMessageAnnouncementRecordType,
    recordId: ObjectID,
  ): string {
    return WorkspaceLiveMessageKey.forRecordAnnouncement(recordType, recordId);
  }

  public static refreshInBackground(
    data: WorkspaceRecordAnnouncementRefreshInput,
  ): void {
    if (!PostgresAppInstance?.isConnected?.()) {
      return;
    }

    this.refresh(data).catch((error: Error) => {
      logger.error(
        `WorkspaceRecordAnnouncementCard: could not refresh ${data.recordType} ${data.recordId.toString()}: ${error}`,
      );
    });
  }

  public static getStateContextBlock(data: {
    stateName?: string | undefined;
    stateEmoji?: string | undefined;
  }): WorkspacePayloadContext | null {
    const stateName: string = (data.stateName || "").trim();

    if (!stateName) {
      return null;
    }

    const prefix: string = (data.stateEmoji || "").trim();
    const text: string = prefix
      ? mdText`${prefix} Current State: **${stateName}**`.toString()
      : mdText`Current State: **${stateName}**`.toString();

    return {
      _type: "WorkspacePayloadContext",
      text: text,
    };
  }

  @CaptureSpan()
  public static async getAppendedBlocks(
    data: WorkspaceRecordAnnouncementRefreshInput,
  ): Promise<Array<MessageBlocksByWorkspaceType>> {
    let baseByWorkspace: Array<MessageBlocksByWorkspaceType>;

    switch (data.recordType) {
      case WorkspaceLiveMessageAnnouncementRecordType.Incident:
        baseByWorkspace =
          await IncidentWorkspaceMessages.getIncidentCreateMessageBlocks({
            incidentId: data.recordId,
            projectId: data.projectId,
            state: {
              isAcknowledged: data.isAcknowledged,
              isResolved: data.isResolved,
            },
          });
        break;
      case WorkspaceLiveMessageAnnouncementRecordType.Alert:
        baseByWorkspace =
          await AlertWorkspaceMessages.getAlertCreateMessageBlocks({
            alertId: data.recordId,
            projectId: data.projectId,
            state: {
              isAcknowledged: data.isAcknowledged,
              isResolved: data.isResolved,
            },
          });
        break;
      case WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode:
        baseByWorkspace =
          await IncidentEpisodeWorkspaceMessages.getIncidentEpisodeCreateMessageBlocks(
            {
              incidentEpisodeId: data.recordId,
              projectId: data.projectId,
              state: {
                isAcknowledged: data.isAcknowledged,
                isResolved: data.isResolved,
              },
            },
          );
        break;
      case WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode:
        baseByWorkspace =
          await AlertEpisodeWorkspaceMessages.getAlertEpisodeCreateMessageBlocks(
            {
              alertEpisodeId: data.recordId,
              projectId: data.projectId,
              state: {
                isAcknowledged: data.isAcknowledged,
                isResolved: data.isResolved,
              },
            },
          );
        break;
      case WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance:
        baseByWorkspace =
          await ScheduledMaintenanceWorkspaceMessages.getScheduledMaintenanceCreateMessageBlocks(
            {
              scheduledMaintenanceId: data.recordId,
              projectId: data.projectId,
              state: {
                isOngoing: data.isOngoing,
                isEnded: data.isEnded,
              },
            },
          );
        break;
    }

    const contextBlock: WorkspacePayloadContext | null =
      this.getStateContextBlock({
        stateName: data.stateName,
        stateEmoji: data.stateEmoji,
      });

    if (!contextBlock) {
      return baseByWorkspace;
    }

    return baseByWorkspace.map(
      (entry: MessageBlocksByWorkspaceType): MessageBlocksByWorkspaceType => {
        const blocks: Array<WorkspaceMessageBlock> = [...entry.messageBlocks];

        if (
          blocks.length > 0 &&
          blocks[0]!._type === "WorkspacePayloadDivider"
        ) {
          blocks.splice(1, 0, contextBlock);
        } else {
          blocks.unshift(contextBlock);
        }

        return {
          workspaceType: entry.workspaceType,
          messageBlocks: blocks,
        };
      },
    );
  }

  @CaptureSpan()
  public static async refresh(
    data: WorkspaceRecordAnnouncementRefreshInput,
  ): Promise<void> {
    const messageKey: string = this.getLiveMessageKey(
      data.recordType,
      data.recordId,
    );

    try {
      await WorkspaceLiveMessages.withLock(
        messageKey,
        async (): Promise<void> => {
          const kept: Array<WorkspaceLiveMessage> =
            await WorkspaceLiveMessageService.findByMessageKey({
              projectId: data.projectId,
              messageKey: messageKey,
            });

          if (kept.length === 0) {
            return;
          }

          const blocksByWorkspaceType: Array<MessageBlocksByWorkspaceType> =
            await this.getAppendedBlocks(data);

          for (const keptMessage of kept) {
            const leadBlocks: Array<WorkspaceMessageBlock> | undefined =
              keptMessage.messageData?.leadBlocks;

            if (!leadBlocks || leadBlocks.length === 0) {
              continue;
            }

            const appended: Array<WorkspaceMessageBlock> | undefined =
              blocksByWorkspaceType.find(
                (entry: MessageBlocksByWorkspaceType): boolean => {
                  return entry.workspaceType === keptMessage.workspaceType;
                },
              )?.messageBlocks;

            if (!appended) {
              continue;
            }

            const messageBlocks: Array<WorkspaceMessageBlock> = [
              ...leadBlocks,
              ...appended,
            ];

            await WorkspaceLiveMessages.updateKept({
              keptMessage: keptMessage,
              messageBlocks: messageBlocks,
              text: WorkspaceNotificationText.fromBlocks(messageBlocks),
            });
          }
        },
      );
    } catch (error) {
      logger.error(
        `WorkspaceRecordAnnouncementCard: could not update kept messages for ${data.recordType} ${data.recordId.toString()} in place: ${error}`,
      );
    }
  }
}
