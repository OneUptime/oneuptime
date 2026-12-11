import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageCardState,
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
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../WorkspaceCreatedCardLines";
import WorkspaceNotificationText from "../WorkspaceNotificationText";
import WorkspaceLiveMessages from "./WorkspaceLiveMessages";

export interface WorkspaceRecordAnnouncementRefreshInput
  extends WorkspaceLiveMessageCardState {
  projectId: ObjectID;
  recordType: WorkspaceLiveMessageAnnouncementRecordType;
  recordId: ObjectID;
}

// A record whose card is drawn again: its kind and its id.
export interface WorkspaceRecordAnnouncementRedrawInput {
  projectId: ObjectID;
  recordType: WorkspaceLiveMessageAnnouncementRecordType;
  recordId: ObjectID;
}

/*
 * The cards, by key, whose redraw waits in this process and has not read
 * the record yet (redrawInBackground).
 */
const REDRAWS_WAITING: Set<string> = new Set<string>();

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
 * The card also says who is on the record now (WorkspaceCreatedCardLines,
 * #13787): who holds which incident role, who owns it, the alerts linked
 * to an incident. Read again each time the card is drawn, and drawn again
 * when one of them changes (redraw), in the state its last edit showed -
 * kept with it (cardState) - so the buttons stay as they were.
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

  /*
   * The card is drawn again - with who is on the record now - in the state
   * each post of it showed last, in the background: an owner, a role or a
   * linked alert changed (#13787). A redraw of the record that waits here
   * already, and has not read it yet, draws this change too: an owner rule
   * adding five teams draws the card twice at most, not five times.
   * Nothing without a database.
   */
  public static redrawInBackground(
    data: WorkspaceRecordAnnouncementRedrawInput,
  ): void {
    if (!PostgresAppInstance?.isConnected?.()) {
      return;
    }

    const messageKey: string = this.getLiveMessageKey(
      data.recordType,
      data.recordId,
    );

    if (REDRAWS_WAITING.has(messageKey)) {
      return;
    }

    REDRAWS_WAITING.add(messageKey);

    const stopWaiting: () => void = (): void => {
      REDRAWS_WAITING.delete(messageKey);
    };

    this.redraw(data, { whenReading: stopWaiting })
      .catch((error: Error) => {
        logger.error(
          `WorkspaceRecordAnnouncementCard: could not redraw ${data.recordType} ${data.recordId.toString()}: ${error}`,
        );
      })
      .finally(stopWaiting);
  }

  // Whether a redraw of the record's card waits here, not yet reading it.
  public static isRedrawWaiting(
    data: WorkspaceRecordAnnouncementRedrawInput,
  ): boolean {
    return REDRAWS_WAITING.has(
      this.getLiveMessageKey(data.recordType, data.recordId),
    );
  }

  /*
   * What follows a record's Created message: its lines (`card`, read now
   * when not given; none when null), its buttons for `data`'s state, and
   * the state's line above them.
   */
  @CaptureSpan()
  public static async getAppendedBlocks(
    data: WorkspaceRecordAnnouncementRefreshInput,
    card?: WorkspaceCreatedCard | null | undefined,
  ): Promise<Array<MessageBlocksByWorkspaceType>> {
    const lines: WorkspaceCreatedCard | null =
      card === undefined
        ? await WorkspaceCreatedCardLines.read({
            projectId: data.projectId,
            recordType: data.recordType,
            recordId: data.recordId,
          })
        : card;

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
            card: lines,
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
            card: lines,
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
              card: lines,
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
              card: lines,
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
              card: lines,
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

  // The record's state changed: every post of its card shows it now.
  @CaptureSpan()
  public static async refresh(
    data: WorkspaceRecordAnnouncementRefreshInput,
  ): Promise<void> {
    await this.draw({
      record: data,
      stateOf: (): WorkspaceLiveMessageCardState => {
        return this.getCardState(data);
      },
      isDrawn: (): boolean => {
        return true;
      },
    });
  }

  /*
   * Who is on the record changed - an owner, a role, a linked alert: each
   * post of its card is drawn again in the state it showed last, with who is
   * on the record now. Only a card posted saying who is on it
   * (createdCardFacts): one posted before keeps what it says until its
   * record's state changes.
   */
  @CaptureSpan()
  public static async redraw(
    data: WorkspaceRecordAnnouncementRedrawInput,
    options?: {
      // Called once the record's lock is held, before anything is read.
      whenReading?: (() => void) | undefined;
    },
  ): Promise<void> {
    await this.draw({
      record: data,
      whenReading: options?.whenReading,
      stateOf: (
        keptMessage: WorkspaceLiveMessage,
      ): WorkspaceLiveMessageCardState => {
        return this.getCardState(keptMessage.messageData?.cardState);
      },
      isDrawn: (keptMessage: WorkspaceLiveMessage): boolean => {
        return Array.isArray(keptMessage.messageData?.createdCardFacts);
      },
    });
  }

  /*
   * What a card's state is kept as: what was given of it, and nothing
   * else - read back from a kept post's JSON, a field of another type is
   * not part of it.
   */
  public static getCardState(
    data: WorkspaceLiveMessageCardState | null | undefined,
  ): WorkspaceLiveMessageCardState {
    const state: WorkspaceLiveMessageCardState = {};

    if (typeof data?.stateName === "string") {
      state.stateName = data.stateName;
    }

    if (typeof data?.stateEmoji === "string") {
      state.stateEmoji = data.stateEmoji;
    }

    if (typeof data?.isAcknowledged === "boolean") {
      state.isAcknowledged = data.isAcknowledged;
    }

    if (typeof data?.isResolved === "boolean") {
      state.isResolved = data.isResolved;
    }

    if (typeof data?.isOngoing === "boolean") {
      state.isOngoing = data.isOngoing;
    }

    if (typeof data?.isEnded === "boolean") {
      state.isEnded = data.isEnded;
    }

    return state;
  }

  /*
   * Each post of the record's card `isDrawn` picks, drawn in the state
   * `stateOf` gives it, with who is on the record now - read once - under
   * the record's lock, so two changes never draw over each other. The
   * state is kept with each post it was drawn in.
   */
  private static async draw(data: {
    record: WorkspaceRecordAnnouncementRedrawInput;
    stateOf: (keptMessage: WorkspaceLiveMessage) => WorkspaceLiveMessageCardState;
    isDrawn: (keptMessage: WorkspaceLiveMessage) => boolean;
    whenReading?: (() => void) | undefined;
  }): Promise<void> {
    const record: WorkspaceRecordAnnouncementRedrawInput = data.record;
    const messageKey: string = this.getLiveMessageKey(
      record.recordType,
      record.recordId,
    );

    try {
      await WorkspaceLiveMessages.withLock(
        messageKey,
        async (): Promise<void> => {
          data.whenReading?.();

          const kept: Array<WorkspaceLiveMessage> = (
            await WorkspaceLiveMessageService.findByMessageKey({
              projectId: record.projectId,
              messageKey: messageKey,
            })
          ).filter((keptMessage: WorkspaceLiveMessage): boolean => {
            return (
              (keptMessage.messageData?.leadBlocks || []).length > 0 &&
              data.isDrawn(keptMessage)
            );
          });

          if (kept.length === 0) {
            return;
          }

          // Who is on the record now: read once for every post of its card.
          const card: WorkspaceCreatedCard = await WorkspaceCreatedCardLines.read(
            {
              projectId: record.projectId,
              recordType: record.recordType,
              recordId: record.recordId,
            },
          );

          // The blocks for each state the posts are drawn in: almost always one.
          const blocksByState: Map<
            string,
            Array<MessageBlocksByWorkspaceType>
          > = new Map();

          for (const keptMessage of kept) {
            const state: WorkspaceLiveMessageCardState = this.getCardState(
              data.stateOf(keptMessage),
            );
            const stateKey: string = JSON.stringify(state);

            if (!blocksByState.has(stateKey)) {
              blocksByState.set(
                stateKey,
                await this.getAppendedBlocks(
                  {
                    ...state,
                    projectId: record.projectId,
                    recordType: record.recordType,
                    recordId: record.recordId,
                  },
                  card,
                ),
              );
            }

            const appended: Array<WorkspaceMessageBlock> | undefined =
              blocksByState
                .get(stateKey)!
                .find((entry: MessageBlocksByWorkspaceType): boolean => {
                  return entry.workspaceType === keptMessage.workspaceType;
                })?.messageBlocks;

            if (!appended) {
              continue;
            }

            const messageBlocks: Array<WorkspaceMessageBlock> = [
              ...(keptMessage.messageData?.leadBlocks || []),
              ...appended,
            ];

            await WorkspaceLiveMessages.updateKept({
              keptMessage: keptMessage,
              messageBlocks: messageBlocks,
              text: WorkspaceNotificationText.fromBlocks(messageBlocks),
              // The state it is drawn in, for the next redraw.
              messageData: {
                ...(keptMessage.messageData || {}),
                cardState: state,
              },
            });
          }
        },
      );
    } catch (error) {
      logger.error(
        `WorkspaceRecordAnnouncementCard: could not update kept messages for ${record.recordType} ${record.recordId.toString()} in place: ${error}`,
      );
    }
  }
}
