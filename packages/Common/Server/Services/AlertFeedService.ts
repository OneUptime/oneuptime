import { Blue500 } from "../../Types/BrandColors";
import Color from "../../Types/Color";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import SavedChatMessage, {
  SavedChatMessageUtil,
} from "../../Types/Workspace/SavedChatMessage";
import PositiveNumber from "../../Types/PositiveNumber";
import { IsBillingEnabled } from "../EnvironmentConfig";
import logger, { LogAttributes } from "../Utils/Logger";
import CountBy from "../Types/Database/CountBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import ProjectReferencesService from "./ProjectReferencesService";
import Model, {
  AlertFeedEventType,
} from "../../Models/DatabaseModels/AlertFeed";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import FeedWorkspaceNotificationUtil, {
  FeedWorkspaceAuthor,
  FeedWorkspaceNotification,
} from "../Utils/Feed/FeedWorkspaceNotification";
import FeedUpdateKinds, {
  ALERT_FEED_UPDATE_KINDS,
} from "../Utils/Feed/FeedUpdateKinds";
import { NotificationRuleUpdateKind } from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { applyAlertRelatedRecordPrivacyFilter } from "../Utils/Alert/AlertPrivacyFilter";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { WorkflowEventOfRow } from "./DatabaseService";
import WorkspaceRecordAnnouncementCard from "../Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import { ALERT_FEED_EVENTS_ON_CREATED_CARD } from "../Utils/Workspace/WorkspaceCreatedCardEvents";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../Types/Workspace/WorkspaceLiveMessageKey";

// The feed entry of one alert moved into a new state with others (createStateChangeFeedItems).
export interface AlertStateChangeFeedItem {
  alertId: ObjectID;
  projectId: ObjectID;
  feedInfoInMarkdown: string;
  moreInformationInMarkdown?: string | undefined;
  displayColor?: Color | undefined;
  // When the alert moved.
  postedAt: Date;
}

export class Service extends ProjectReferencesService<Model> {
  // countBy applies the exact same applyAlertRelatedRecordPrivacyFilter as onBeforeFind.
  public override supportsParallelListCount: boolean = true;
  public constructor() {
    super(Model);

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
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyAlertRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyAlertRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    updateBy.query = applyAlertRelatedRecordPrivacyFilter(
      updateBy.query,
      updateBy.props,
    );
    return { updateBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = applyAlertRelatedRecordPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );
    return { deleteBy, carryForward: null };
  }

  @CaptureSpan()
  public async createAlertFeedItem(data: {
    alertId: ObjectID;
    feedInfoInMarkdown: string;
    alertFeedEventType: AlertFeedEventType;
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
    // Posted to Slack and Microsoft Teams too (FeedWorkspaceNotification).
    workspaceNotification?: FeedWorkspaceNotification | undefined;
    /*
     * Throws when the entry could not be written, after logging it as ever,
     * instead of going on without it: for an entry its caller writes again
     * on a later run - the one that says a grouping rule skipped the
     * alert's pages (#13540), or that nobody was paged for an alert created
     * already acknowledged or resolved (OnCallNotRunOnCreate, #13554), which
     * the alert's follow-up job writes again when its paging step fails. A
     * post to Slack or Microsoft Teams that fails is only logged still.
     */
    throwIfNotWritten?: boolean | undefined;
  }): Promise<void> {
    try {
      if (!data.alertId) {
        throw new BadDataException("Alert ID is required");
      }

      if (!data.feedInfoInMarkdown) {
        throw new BadDataException("Log in markdown is required");
      }

      if (!data.alertFeedEventType) {
        throw new BadDataException("Alert log event is required");
      }

      if (!data.projectId) {
        throw new BadDataException("Project ID is required");
      }

      const alertFeed: Model = new Model();

      if (!data.displayColor) {
        data.displayColor = Blue500;
      }

      if (data.userId) {
        alertFeed.userId = data.userId;
      }

      alertFeed.displayColor = data.displayColor;

      alertFeed.alertId = data.alertId;
      alertFeed.feedInfoInMarkdown = data.feedInfoInMarkdown;
      alertFeed.alertFeedEventType = data.alertFeedEventType;
      alertFeed.projectId = data.projectId;

      if (data.aiRunId) {
        alertFeed.aiRunId = data.aiRunId;
      }

      // When it happened: the time the caller gives, or now.
      alertFeed.postedAt = data.postedAt || OneUptimeDate.getCurrentDate();

      if (data.moreInformationInMarkdown) {
        alertFeed.moreInformationInMarkdown = data.moreInformationInMarkdown;
      }

      if (data.savedFromChatMessage) {
        alertFeed.savedFromChatMessage = SavedChatMessageUtil.toJSON(
          data.savedFromChatMessage,
        );
      }

      await this.create({
        data: alertFeed,
        props: {
          isRoot: true,
        },
      });

      try {
        // send notification to slack and teams
        if (data.workspaceNotification?.sendWorkspaceNotification) {
          await this.sendWorkspaceNotification({
            projectId: data.projectId,
            alertId: data.alertId,
            feedInfoInMarkdown: data.feedInfoInMarkdown,
            workspaceNotification: data.workspaceNotification,
            // Which updates it is: posted where a rule wants one of them.
            updateKinds: FeedUpdateKinds.resolve({
              named: data.workspaceNotification.updateKinds,
              ofType: ALERT_FEED_UPDATE_KINDS[data.alertFeedEventType],
            }),
            author: FeedWorkspaceNotificationUtil.getAuthor({
              workspaceNotification: data.workspaceNotification,
              userId: data.userId,
              savedFromChatMessage: data.savedFromChatMessage,
            }),
          });
        }
      } catch (e) {
        logger.error("Error in sending notification to slack and teams", {
          projectId: data.projectId?.toString(),
          alertId: data.alertId?.toString(),
        } as LogAttributes);
        logger.error(e, {
          projectId: data.projectId?.toString(),
          alertId: data.alertId?.toString(),
        } as LogAttributes);

        // we dont throw this error as it is not a critical error
      }
    } catch (error) {
      logger.error("AlertFeedService.createAlertFeedItem", {
        projectId: data.projectId?.toString(),
        alertId: data.alertId?.toString(),
      } as LogAttributes);
      logger.error(error, {
        projectId: data.projectId?.toString(),
        alertId: data.alertId?.toString(),
      } as LogAttributes);

      // Its caller writes it again on a later run.
      if (data.throwIfNotWritten) {
        throw error;
      }

      // we dont want to throw the error here, as this is a non-critical operation
    }

    /*
     * Who is on the alert changed - an owner: its Created card says who
     * is on it now (#13787), whether or not the entry was written.
     */
    if (
      data.alertId &&
      data.projectId &&
      ALERT_FEED_EVENTS_ON_CREATED_CARD.has(data.alertFeedEventType)
    ) {
      WorkspaceRecordAnnouncementCard.redrawInBackground({
        projectId: data.projectId,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
        recordId: data.alertId,
      });
    }
  }

  /*
   * THE FEED ENTRIES OF ALERTS MOVED INTO A NEW STATE TOGETHER, BY ONEUPTIME
   * (AlertStatesChange, #12329): each worded as the alert's own state change
   * words it, written with one INSERT for every few hundred, each with its
   * On Create workflow event, as createAlertFeedItem's create posts it.
   * None is posted to Slack or Microsoft Teams here: each alert's own
   * channels are told of its move afterwards (AlertStatesChange, #12682),
   * and what moved them - their episode, their incident - says how many
   * moved, once, where it is posted. Never throws: entries that cannot be
   * written are logged, as createAlertFeedItem logs one.
   */
  @CaptureSpan()
  public async createStateChangeFeedItems(
    items: Array<AlertStateChangeFeedItem>,
  ): Promise<void> {
    if (items.length === 0) {
      return;
    }

    try {
      const rows: Array<Model> = items.map(
        (item: AlertStateChangeFeedItem): Model => {
          const alertFeed: Model = new Model();
          alertFeed.alertId = item.alertId;
          alertFeed.projectId = item.projectId;
          alertFeed.alertFeedEventType = AlertFeedEventType.AlertStateChanged;
          alertFeed.feedInfoInMarkdown = item.feedInfoInMarkdown;
          alertFeed.displayColor = item.displayColor || Blue500;
          alertFeed.postedAt = item.postedAt;

          if (item.moreInformationInMarkdown) {
            alertFeed.moreInformationInMarkdown =
              item.moreInformationInMarkdown;
          }

          return alertFeed;
        },
      );

      const created: Array<Model> = await this.createMany({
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
        `AlertFeedService.createStateChangeFeedItems: the feed entries of ${items.length} alerts moved into a new state could not be written.`,
        {
          projectId: items[0]?.projectId?.toString(),
        } as LogAttributes,
      );
      logger.error(error, {
        projectId: items[0]?.projectId?.toString(),
      } as LogAttributes);
    }
  }

  /*
   * Posts an entry to the record's Slack and Microsoft Teams channels,
   * opening with the author the entry names (FeedWorkspaceNotification).
   */
  @CaptureSpan()
  public async sendWorkspaceNotification(data: {
    projectId: ObjectID;
    alertId: ObjectID;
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
          alertId: data.alertId,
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
