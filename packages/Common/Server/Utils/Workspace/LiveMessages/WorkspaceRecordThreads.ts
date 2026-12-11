import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageData,
  WorkspaceLiveMessageDestinationType,
} from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceMessagePayload from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceLiveMessageService from "../../../Services/WorkspaceLiveMessageService";
import type { NotificationFor } from "../../../Services/WorkspaceNotificationRuleService";
import logger, { LogAttributes } from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import { WorkspaceSendMessageResponse } from "../WorkspaceBase";
import WorkspaceStoredValue from "../WorkspaceStoredValue";
import WorkspaceLiveMessages from "./WorkspaceLiveMessages";

/*
 * THREAD ROOTS FOR RECORD UPDATES IN EXISTING SHARED CHANNELS (issue #12997).
 *
 * Each lifecycle record (incident, alert, episode or scheduled maintenance)
 * keeps its initial announcement card per channel under
 * WorkspaceLiveMessageKey.forRecordAnnouncement(...). When a notification rule
 * posts follow-up updates in a thread in existing channels, this helper:
 *
 *   1. Reads the record's announcement message IDs per channel so each
 *      workspace provider can reply under the right thread root after
 *      resolving channel names to channel IDs;
 *   2. Handles two fallback cases after sending, with zero extra DB writes
 *      in the normal path:
 *        - Late-matching rule: a channel that never received the Created card
 *          records its first posted update as the channel's thread root
 *          (without leadBlocks, so WorkspaceRecordAnnouncementCard never
 *          overwrites it);
 *        - Deleted Created card: when a provider falls back to posting
 *          top-level because the original thread root was deleted, records
 *          the fallback message ID in messageData.threadRootMessageId so
 *          subsequent replies stay together in one thread.
 */
export default class WorkspaceRecordThreads {
  /*
   * The WorkspaceLiveMessage key holding a record's initial announcement
   * cards, or null for record kinds that do not anchor threads (monitors,
   * on-call policies, security cases).
   */
  public static getAnnouncementKey(
    notificationFor: NotificationFor | undefined,
  ): string | null {
    if (!notificationFor) {
      return null;
    }

    if (notificationFor.incidentId) {
      return WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.Incident,
        notificationFor.incidentId,
      );
    }

    if (notificationFor.alertId) {
      return WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.Alert,
        notificationFor.alertId,
      );
    }

    if (notificationFor.incidentEpisodeId) {
      return WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
        notificationFor.incidentEpisodeId,
      );
    }

    if (notificationFor.alertEpisodeId) {
      return WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        notificationFor.alertEpisodeId,
      );
    }

    if (notificationFor.scheduledMaintenanceId) {
      return WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
        notificationFor.scheduledMaintenanceId,
      );
    }

    return null;
  }

  /*
   * The message ID that replies hang off for a kept announcement row: the
   * fallback root if the original card was deleted, else the card's own ID.
   */
  public static getThreadRootId(
    keptMessage: Pick<WorkspaceLiveMessage, "messageId" | "messageData">,
  ): string | undefined {
    const fallbackRoot: string | undefined =
      keptMessage.messageData?.threadRootMessageId?.trim();

    if (fallbackRoot) {
      return fallbackRoot;
    }

    const messageId: string | undefined = keptMessage.messageId?.trim();

    return messageId || undefined;
  }

  /*
   * Reads stored announcement thread roots for a record, grouped by workspace
   * type and resolved channel ID. Never throws.
   */
  @CaptureSpan()
  public static async getThreadRootsByWorkspace(data: {
    projectId: ObjectID;
    notificationFor: NotificationFor;
  }): Promise<Map<WorkspaceType, Record<string, string>>> {
    const rootsByWorkspace: Map<
      WorkspaceType,
      Record<string, string>
    > = new Map<WorkspaceType, Record<string, string>>();

    const messageKey: string | null = this.getAnnouncementKey(
      data.notificationFor,
    );

    if (!messageKey) {
      return rootsByWorkspace;
    }

    try {
      const keptMessages: Array<WorkspaceLiveMessage> =
        await WorkspaceLiveMessageService.findByMessageKey({
          projectId: data.projectId,
          messageKey: messageKey,
        });

      for (const keptMessage of keptMessages) {
        if (
          !keptMessage.workspaceType ||
          !keptMessage.channelId ||
          keptMessage.destinationType !==
            WorkspaceLiveMessageDestinationType.Channel
        ) {
          continue;
        }

        const rootId: string | undefined = this.getThreadRootId(keptMessage);

        if (!rootId) {
          continue;
        }

        const byChannel: Record<string, string> =
          rootsByWorkspace.get(keptMessage.workspaceType) || {};

        if (!byChannel[keptMessage.channelId]) {
          byChannel[keptMessage.channelId] = rootId;
        }

        rootsByWorkspace.set(keptMessage.workspaceType, byChannel);
      }
    } catch (err) {
      logger.error("Could not read workspace record thread roots.", {
        projectId: data.projectId.toString(),
      } as LogAttributes);
      logger.error(err, {
        projectId: data.projectId.toString(),
      } as LogAttributes);
    }

    return rootsByWorkspace;
  }

  /*
   * Persists thread roots learned during a threaded send:
   *  - A channel that had no stored announcement yet (late-matching rule)
   *    keeps its first posted update as its thread root;
   *  - A channel whose thread root was deleted (fellBackFromDeletedThread)
   *    records the top-level fallback post as messageData.threadRootMessageId.
   *
   * Does zero DB work in the normal case where every reply landed in an
   * existing thread. Never throws.
   */
  @CaptureSpan()
  public static async recordRootsAfterSend(data: {
    projectId: ObjectID;
    notificationFor: NotificationFor;
    payloads: Array<WorkspaceMessagePayload>;
    responses: Array<WorkspaceSendMessageResponse>;
  }): Promise<void> {
    const messageKey: string | null = this.getAnnouncementKey(
      data.notificationFor,
    );

    if (!messageKey) {
      return;
    }

    interface RootUpdate {
      workspaceType: WorkspaceType;
      channelId: string;
      channelName: string;
      teamId?: string | undefined;
      rootMessageId: string;
      isFallbackFromDeletedThread: boolean;
    }

    const pendingUpdates: Array<RootUpdate> = [];

    for (let index: number = 0; index < data.payloads.length; index++) {
      const payload: WorkspaceMessagePayload = data.payloads[index]!;
      const response: WorkspaceSendMessageResponse | undefined =
        data.responses[index];

      if (
        !response ||
        response.workspaceType !== payload.workspaceType ||
        (payload.replyToMessageIdByChannelId === undefined &&
          !payload.replyToMessageId)
      ) {
        continue;
      }

      const knownByChannel: Record<string, string> =
        payload.replyToMessageIdByChannelId || {};

      for (const thread of response.threads) {
        const channelId: string | undefined = thread.channel?.id;
        const rootCandidate: string | undefined =
          thread.firstThreadId || thread.threadId;

        if (
          !channelId ||
          !rootCandidate ||
          !WorkspaceStoredValue.isStorableId(rootCandidate)
        ) {
          continue;
        }

        const hadKnownRoot: boolean = Boolean(
          knownByChannel[channelId] || payload.replyToMessageId,
        );
        const needsCreate: boolean = !hadKnownRoot;
        const needsFallbackUpdate: boolean = Boolean(
          thread.fellBackFromDeletedThread,
        );

        if (!needsCreate && !needsFallbackUpdate) {
          continue;
        }

        pendingUpdates.push({
          workspaceType: payload.workspaceType,
          channelId: channelId,
          channelName: thread.channel.name || "",
          teamId: payload.teamId || thread.channel.teamId,
          rootMessageId: rootCandidate,
          isFallbackFromDeletedThread: needsFallbackUpdate,
        });
      }
    }

    if (pendingUpdates.length === 0) {
      return;
    }

    try {
      await WorkspaceLiveMessages.withLock(
        messageKey,
        async (): Promise<void> => {
          const existingRows: Array<WorkspaceLiveMessage> =
            await WorkspaceLiveMessageService.findByMessageKey({
              projectId: data.projectId,
              messageKey: messageKey,
            });

          for (const update of pendingUpdates) {
            if (
              !WorkspaceLiveMessages.canKeepPlace({
                projectId: data.projectId,
                channelId: update.channelId,
                teamId: update.teamId,
              })
            ) {
              continue;
            }

            const existing: WorkspaceLiveMessage | undefined =
              existingRows.find((row: WorkspaceLiveMessage): boolean => {
                return (
                  row.workspaceType === update.workspaceType &&
                  row.destinationType ===
                    WorkspaceLiveMessageDestinationType.Channel &&
                  row.channelId === update.channelId
                );
              });

            if (existing && existing.id) {
              if (!update.isFallbackFromDeletedThread) {
                continue;
              }

              const nextData: WorkspaceLiveMessageData = {
                ...(existing.messageData || {}),
                threadRootMessageId: update.rootMessageId,
              };

              await WorkspaceLiveMessageService.updateOneById({
                id: existing.id,
                data: {
                  messageData: nextData,
                },
                props: {
                  isRoot: true,
                },
              });

              existing.messageData = nextData;
              continue;
            }

            const row: WorkspaceLiveMessage = new WorkspaceLiveMessage();
            row.projectId = data.projectId;
            row.workspaceType = update.workspaceType;
            row.messageKey = messageKey;
            row.destinationType = WorkspaceLiveMessageDestinationType.Channel;
            row.channelId = update.channelId;
            row.channelName =
              WorkspaceStoredValue.channelName(update.channelName) || "";

            if (update.teamId) {
              row.teamId = update.teamId;
            }

            row.messageId = update.rootMessageId;
            row.contentHash = "";
            row.messageData = {};

            const created: WorkspaceLiveMessage =
              await WorkspaceLiveMessageService.create({
                data: row,
                props: {
                  isRoot: true,
                },
              });

            existingRows.push(created);
          }
        },
      );
    } catch (err) {
      logger.error("Could not save workspace record thread roots.", {
        projectId: data.projectId.toString(),
      } as LogAttributes);
      logger.error(err, {
        projectId: data.projectId.toString(),
      } as LogAttributes);
    }
  }
}
