import { Blue500 } from "../../Types/BrandColors";
import Color from "../../Types/Color";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import WorkspacePostedMessage from "../../Types/Workspace/WorkspacePostedMessage";
import SavedChatMessage, {
  SavedChatMessageUtil,
} from "../../Types/Workspace/SavedChatMessage";
import PositiveNumber from "../../Types/PositiveNumber";
import CountBy from "../Types/Database/CountBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import { IsBillingEnabled } from "../EnvironmentConfig";
import logger, { LogAttributes } from "../Utils/Logger";
import ProjectReferencesService from "./ProjectReferencesService";
import IncidentFeed, {
  IncidentFeedEventType,
} from "../../Models/DatabaseModels/IncidentFeed";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import FeedWorkspaceNotificationUtil, {
  FeedWorkspaceAuthor,
  FeedWorkspaceNotification,
} from "../Utils/Feed/FeedWorkspaceNotification";
import FeedUpdateKinds, {
  INCIDENT_FEED_UPDATE_KINDS,
} from "../Utils/Feed/FeedUpdateKinds";
import { NotificationRuleUpdateKind } from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { applyIncidentRelatedRecordPrivacyFilter } from "../Utils/Incident/IncidentPrivacyFilter";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import {
  FeedApiKeyActor,
  UNNAMED_API_KEY_NAME,
} from "../Utils/Feed/FeedApiKeyActor";
import { WorkflowEventOfRow } from "./DatabaseService";
import WorkspaceRecordAnnouncementCard from "../Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import { INCIDENT_FEED_EVENTS_ON_CREATED_CARD } from "../Utils/Workspace/WorkspaceCreatedCardEvents";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../Types/Workspace/WorkspaceLiveMessageKey";

/*
 * What creating a feed item posted (postIncidentFeedItem): the item, and
 * each message it went out as in the incident's Slack, Microsoft Teams and
 * Mattermost channels - none when it was not posted there.
 */
export interface IncidentFeedItemPosted {
  feedId: ObjectID;
  messages: Array<WorkspacePostedMessage>;
}

// The feed entry of one incident moved into a new state with others (createStateChangeFeedItems).
export interface IncidentStateChangeFeedItem {
  incidentId: ObjectID;
  projectId: ObjectID;
  feedInfoInMarkdown: string;
  moreInformationInMarkdown?: string | undefined;
  displayColor?: Color | undefined;
  // When the incident moved.
  postedAt: Date;
}

export class Service extends ProjectReferencesService<IncidentFeed> {
  // countBy applies the exact same applyIncidentRelatedRecordPrivacyFilter as onBeforeFind.
  public override supportsParallelListCount: boolean = true;
  public constructor() {
    super(IncidentFeed);

    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }
  }

  /*
   * Feed items are mostly written by OneUptime itself as things happen, naming
   * the record they are about and crediting whoever did it - someone who may
   * have left the project since, or an admin from outside it. Refusing one of
   * those would only lose the item. A feed item written by an API call or a
   * workflow is checked like any other write.
   */
  protected override checksServerWrites(): boolean {
    return false;
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<IncidentFeed>,
  ): Promise<OnFind<IncidentFeed>> {
    findBy.query = applyIncidentRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<IncidentFeed>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<IncidentFeed>,
  ): Promise<OnUpdate<IncidentFeed>> {
    await super.onBeforeUpdate(updateBy);

    updateBy.query = applyIncidentRelatedRecordPrivacyFilter(
      updateBy.query,
      updateBy.props,
    );
    return { updateBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<IncidentFeed>,
  ): Promise<OnDelete<IncidentFeed>> {
    deleteBy.query = applyIncidentRelatedRecordPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );
    return { deleteBy, carryForward: null };
  }

  /*
   * THE FEED ENTRIES OF INCIDENTS MOVED INTO A NEW STATE TOGETHER, BY
   * ONEUPTIME (IncidentStatesChange, #12683): each worded as the incident's
   * own state change words it, written with one INSERT for every few
   * hundred, each with its On Create workflow event, as createIncidentFeedItem's
   * create posts it. None is posted to Slack or Microsoft Teams here: each
   * incident's own channels are told of its move afterwards, and the
   * episode that moved them says how many moved, once, where it is posted.
   * Credited to nobody: OneUptime moved them. Never throws: entries that
   * cannot be written are logged, as createIncidentFeedItem logs one.
   */
  @CaptureSpan()
  public async createStateChangeFeedItems(
    items: Array<IncidentStateChangeFeedItem>,
  ): Promise<void> {
    if (items.length === 0) {
      return;
    }

    try {
      const rows: Array<IncidentFeed> = items.map(
        (item: IncidentStateChangeFeedItem): IncidentFeed => {
          const incidentFeed: IncidentFeed = new IncidentFeed();
          incidentFeed.incidentId = item.incidentId;
          incidentFeed.projectId = item.projectId;
          incidentFeed.incidentFeedEventType =
            IncidentFeedEventType.IncidentStateChanged;
          incidentFeed.feedInfoInMarkdown = item.feedInfoInMarkdown;
          incidentFeed.displayColor = item.displayColor || Blue500;
          incidentFeed.postedAt = item.postedAt;

          if (item.moreInformationInMarkdown) {
            incidentFeed.moreInformationInMarkdown =
              item.moreInformationInMarkdown;
          }

          return incidentFeed;
        },
      );

      const created: Array<IncidentFeed> = await this.createMany({
        items: rows,
        props: {
          isRoot: true,
        },
      });

      if (!this.getModel().enableWorkflowOn?.create) {
        return;
      }

      const written: Array<{ id: ObjectID; projectId: ObjectID }> = [];

      for (const row of created) {
        if (row.id && row.projectId) {
          written.push({ id: row.id, projectId: row.projectId });
        }
      }

      // Whether a workflow listens, asked once for them all.
      const events: Map<string, WorkflowEventOfRow> =
        await this.getWorkflowEventsOfRows({
          rows: written,
          triggerType: "on-create",
        });

      for (const row of written) {
        await this.triggerWorkflowAfterWrite({
          id: row.id,
          projectId: row.projectId,
          triggerType: "on-create",
          event: events.get(row.id.toString().toLowerCase()),
        });
      }
    } catch (error) {
      logger.error(
        `IncidentFeedService.createStateChangeFeedItems: the feed entries of ${items.length} incidents moved into a new state could not be written.`,
        {
          projectId: items[0]?.projectId?.toString(),
        } as LogAttributes,
      );
      logger.error(error, {
        projectId: items[0]?.projectId?.toString(),
      } as LogAttributes);
    }
  }

  @CaptureSpan()
  public async createIncidentFeedItem(data: {
    incidentId: ObjectID;
    feedInfoInMarkdown: string;
    incidentFeedEventType: IncidentFeedEventType;
    projectId: ObjectID;
    moreInformationInMarkdown?: string | undefined;
    displayColor?: Color | undefined;
    userId?: ObjectID | undefined;
    postedAt?: Date | undefined;
    /*
     * A note saved from a Slack or Microsoft Teams message: who wrote it,
     * in which chat, and when (SavedChatMessage). The row's user is
     * whoever saved it.
     */
    savedFromChatMessage?: SavedChatMessage | undefined;
    aiRunId?: ObjectID | undefined;
    /*
     * The project API key that made the change, when no person did
     * (Utils/Feed/FeedApiKeyActor.fromProps of the write's props): the item
     * names it as its author. Ignored when the item has a user.
     */
    apiKeyActor?: FeedApiKeyActor | undefined;
    /*
     * Posted to Slack and Microsoft Teams too (FeedWorkspaceNotification),
     * opening with the person - or the API key - the item names.
     */
    workspaceNotification?: FeedWorkspaceNotification | undefined;
    /*
     * Throws when the item could not be written, after logging it as ever,
     * instead of going on without it: for an item its caller writes again
     * on a later run - the one that says nobody was paged for an incident
     * declared already acknowledged or resolved, which the incident's
     * follow-up job writes again when its paging step fails
     * (OnCallNotRunOnCreate, #13554). A post to Slack or Microsoft Teams
     * that fails is only logged still.
     */
    throwIfNotWritten?: boolean | undefined;
  }): Promise<void> {
    await this.createAndPostIncidentFeedItem({ data, keepPosts: false });
  }

  /*
   * createIncidentFeedItem, saying what it posted: the item it created, and
   * each message it went out as in the incident's channels - for an item
   * OneUptime may take back later, such as what OneUptime AI read in a
   * call's transcript, deleted with the transcript (CallSummaryPosts).
   * Never throws, as createIncidentFeedItem does not unless asked to
   * (throwIfNotWritten), which this is not: null when the item could not be
   * created.
   */
  @CaptureSpan()
  public async postIncidentFeedItem(
    data: Omit<
      Parameters<Service["createIncidentFeedItem"]>[0],
      "throwIfNotWritten"
    >,
  ): Promise<IncidentFeedItemPosted | null> {
    return await this.createAndPostIncidentFeedItem({ data, keepPosts: true });
  }

  private async createAndPostIncidentFeedItem(input: {
    data: Parameters<Service["createIncidentFeedItem"]>[0];
    // Whether to tell where its message was posted (postIncidentFeedItem).
    keepPosts: boolean;
  }): Promise<IncidentFeedItemPosted | null> {
    const data: Parameters<Service["createIncidentFeedItem"]>[0] = input.data;
    let posted: IncidentFeedItemPosted | null = null;

    try {
      logger.debug("IncidentFeedService.createIncidentFeedItem", {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes);
      logger.debug(data, {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes);

      const incidentFeed: IncidentFeed = new IncidentFeed();

      if (!data.incidentId) {
        throw new BadDataException("Incident ID is required");
      }

      if (!data.feedInfoInMarkdown) {
        throw new BadDataException("Log in markdown is required");
      }

      if (!data.incidentFeedEventType) {
        throw new BadDataException("Incident log event is required");
      }

      if (!data.projectId) {
        throw new BadDataException("Project ID is required");
      }

      if (!data.displayColor) {
        data.displayColor = Blue500;
      }

      incidentFeed.displayColor = data.displayColor;
      incidentFeed.incidentId = data.incidentId;
      incidentFeed.feedInfoInMarkdown = data.feedInfoInMarkdown;
      incidentFeed.incidentFeedEventType = data.incidentFeedEventType;
      incidentFeed.projectId = data.projectId;

      if (data.aiRunId) {
        incidentFeed.aiRunId = data.aiRunId;
      }

      // When it happened: the time the caller gives, or now.
      incidentFeed.postedAt = data.postedAt || OneUptimeDate.getCurrentDate();

      if (data.userId) {
        incidentFeed.userId = data.userId;
      } else if (data.apiKeyActor?.apiKeyId) {
        incidentFeed.apiKeyId = data.apiKeyActor.apiKeyId;
        incidentFeed.apiKeyName =
          data.apiKeyActor.apiKeyName || UNNAMED_API_KEY_NAME;
      }

      if (data.moreInformationInMarkdown) {
        incidentFeed.moreInformationInMarkdown = data.moreInformationInMarkdown;
      }

      if (data.savedFromChatMessage) {
        incidentFeed.savedFromChatMessage = SavedChatMessageUtil.toJSON(
          data.savedFromChatMessage,
        );
      }

      const createdIncidentFeed: IncidentFeed = await this.create({
        data: incidentFeed,
        props: {
          isRoot: true,
        },
      });

      if (createdIncidentFeed.id) {
        posted = { feedId: createdIncidentFeed.id, messages: [] };
      }

      logger.debug("Incident Feed created", {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes);
      logger.debug(createdIncidentFeed, {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes);

      try {
        // send notification to slack and teams
        if (
          data.workspaceNotification &&
          data.workspaceNotification?.sendWorkspaceNotification
        ) {
          await this.sendWorkspaceNotification({
            projectId: data.projectId,
            incidentId: data.incidentId,
            feedInfoInMarkdown: data.feedInfoInMarkdown,
            workspaceNotification: input.keepPosts
              ? {
                  ...data.workspaceNotification,
                  onPosted: (messages: Array<WorkspacePostedMessage>): void => {
                    if (posted) {
                      posted.messages = messages;
                    }

                    data.workspaceNotification?.onPosted?.(messages);
                  },
                }
              : data.workspaceNotification,
            // Which updates it is: posted where a rule wants one of them.
            updateKinds: FeedUpdateKinds.resolve({
              named: data.workspaceNotification.updateKinds,
              ofType: INCIDENT_FEED_UPDATE_KINDS[data.incidentFeedEventType],
            }),
            author: FeedWorkspaceNotificationUtil.getAuthor({
              workspaceNotification: data.workspaceNotification,
              userId: data.userId,
              apiKeyActor: data.apiKeyActor,
              savedFromChatMessage: data.savedFromChatMessage,
            }),
          });
        }
      } catch (e) {
        logger.error("Error in sending notification to slack and teams", {
          projectId: data.projectId?.toString(),
          incidentId: data.incidentId?.toString(),
        } as LogAttributes);
        logger.error(e, {
          projectId: data.projectId?.toString(),
          incidentId: data.incidentId?.toString(),
        } as LogAttributes);

        // we dont throw this error as it is not a critical error
      }
    } catch (e) {
      logger.error("Error in creating incident feed", {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes);
      logger.error(e, {
        projectId: data.projectId?.toString(),
        incidentId: data.incidentId?.toString(),
      } as LogAttributes);

      // Its caller writes it again on a later run.
      if (data.throwIfNotWritten) {
        throw e;
      }

      // we dont throw this error as it is not a critical error
    }


    /*
     * Who is on the incident changed - an owner, a role, a linked alert:
     * its Created card says who is on it now (#13787), whether or not the
     * entry was written.
     */
    if (
      data.incidentId &&
      data.projectId &&
      INCIDENT_FEED_EVENTS_ON_CREATED_CARD.has(data.incidentFeedEventType)
    ) {
      WorkspaceRecordAnnouncementCard.redrawInBackground({
        projectId: data.projectId,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: data.incidentId,
      });
    }
    return posted;
  }

  /*
   * Posts an entry to the record's Slack and Microsoft Teams channels,
   * opening with the author the entry names (FeedWorkspaceNotification).
   */
  @CaptureSpan()
  public async sendWorkspaceNotification(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    feedInfoInMarkdown: string;
    workspaceNotification: FeedWorkspaceNotification;
    // Who the message opens with (FeedWorkspaceNotificationUtil.getAuthor).
    author?: FeedWorkspaceAuthor | undefined;
    /*
     * Which updates the entry is (FeedUpdateKinds): posted only where a
     * rule wants one of them. Left out, wherever its messages go.
     */
    updateKinds?: Array<NotificationRuleUpdateKind> | undefined;
  }): Promise<void> {
    return await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      {
        projectId: data.projectId,
        notificationFor: {
          incidentId: data.incidentId,
        },
        feedInfoInMarkdown: data.feedInfoInMarkdown,
        notificationText: data.workspaceNotification.notificationText,
        workspaceNotification:
          FeedWorkspaceNotificationUtil.toWorkspaceNotification({
            workspaceNotification: data.workspaceNotification,
            author: data.author,
            updateKinds: data.updateKinds,
          }),
      },
    );
  }
}

export default new Service();
