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
import FeedPostLater from "../Utils/Feed/FeedPostLater";
import logger, { LogAttributes } from "../Utils/Logger";
import CountBy from "../Types/Database/CountBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import ProjectReferencesService from "./ProjectReferencesService";
import Model, {
  AlertEpisodeFeedEventType,
} from "../../Models/DatabaseModels/AlertEpisodeFeed";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import FeedWorkspaceNotificationUtil, {
  FeedWorkspaceAuthor,
  FeedWorkspaceNotification,
} from "../Utils/Feed/FeedWorkspaceNotification";
import FeedUpdateKinds, {
  ALERT_EPISODE_FEED_UPDATE_KINDS,
} from "../Utils/Feed/FeedUpdateKinds";
import { NotificationRuleUpdateKind } from "../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { applyAlertEpisodeRelatedRecordPrivacyFilter } from "../Utils/AlertEpisode/AlertEpisodePrivacyFilter";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import WorkspaceRecordAnnouncementCard from "../Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import { ALERT_EPISODE_FEED_EVENTS_ON_CREATED_CARD } from "../Utils/Workspace/WorkspaceCreatedCardEvents";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../Types/Workspace/WorkspaceLiveMessageKey";

export class Service extends ProjectReferencesService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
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
    findBy.query = applyAlertEpisodeRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyAlertEpisodeRelatedRecordPrivacyFilter(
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

    updateBy.query = applyAlertEpisodeRelatedRecordPrivacyFilter(
      updateBy.query,
      updateBy.props,
    );
    return { updateBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    deleteBy.query = applyAlertEpisodeRelatedRecordPrivacyFilter(
      deleteBy.query,
      deleteBy.props,
    );
    return { deleteBy, carryForward: null };
  }

  @CaptureSpan()
  public async createAlertEpisodeFeedItem(data: {
    alertEpisodeId: ObjectID;
    feedInfoInMarkdown: string;
    alertEpisodeFeedEventType: AlertEpisodeFeedEventType;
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
    // Posted to Slack and Microsoft Teams too (FeedWorkspaceNotification).
    workspaceNotification?: FeedWorkspaceNotification | undefined;
    /*
     * Hands the entry's post over, to send once the caller is ready
     * (FeedPostLater), instead of sending it before this returns.
     */
    postWorkspaceNotificationLater?: FeedPostLater | undefined;
    /*
     * Throws when the entry could not be written, after logging it as ever,
     * instead of going on without it: for an entry its caller writes again
     * on a later run - the one that says nobody was paged for an episode
     * created already acknowledged or resolved (OnCallNotRunOnCreate,
     * #13554), or that names the on-call policies its create ran
     * (OnCallPoliciesExecutedEntry, #13595), which the episode's follow-up
     * job writes again when its paging step fails. A post to Slack or
     * Microsoft Teams that fails is only logged still.
     */
    throwIfNotWritten?: boolean | undefined;
  }): Promise<void> {
    try {
      if (!data.alertEpisodeId) {
        throw new BadDataException("Alert Episode ID is required");
      }

      if (!data.feedInfoInMarkdown) {
        throw new BadDataException("Log in markdown is required");
      }

      if (!data.alertEpisodeFeedEventType) {
        throw new BadDataException("Alert episode log event is required");
      }

      if (!data.projectId) {
        throw new BadDataException("Project ID is required");
      }

      const alertEpisodeFeed: Model = new Model();

      if (!data.displayColor) {
        data.displayColor = Blue500;
      }

      if (data.userId) {
        alertEpisodeFeed.userId = data.userId;
      }

      alertEpisodeFeed.displayColor = data.displayColor;

      alertEpisodeFeed.alertEpisodeId = data.alertEpisodeId;
      alertEpisodeFeed.feedInfoInMarkdown = data.feedInfoInMarkdown;
      alertEpisodeFeed.alertEpisodeFeedEventType =
        data.alertEpisodeFeedEventType;
      alertEpisodeFeed.projectId = data.projectId;

      if (!data.postedAt) {
        alertEpisodeFeed.postedAt = OneUptimeDate.getCurrentDate();
      } else {
        alertEpisodeFeed.postedAt = data.postedAt;
      }

      if (data.moreInformationInMarkdown) {
        alertEpisodeFeed.moreInformationInMarkdown =
          data.moreInformationInMarkdown;
      }

      if (data.savedFromChatMessage) {
        alertEpisodeFeed.savedFromChatMessage = SavedChatMessageUtil.toJSON(
          data.savedFromChatMessage,
        );
      }

      await this.create({
        data: alertEpisodeFeed,
        props: {
          isRoot: true,
        },
      });

      const post: () => Promise<void> = async (): Promise<void> => {
        try {
          if (
            data.workspaceNotification &&
            data.workspaceNotification?.sendWorkspaceNotification
          ) {
            await this.sendWorkspaceNotification({
              projectId: data.projectId,
              alertEpisodeId: data.alertEpisodeId,
              feedInfoInMarkdown: data.feedInfoInMarkdown,
              workspaceNotification: data.workspaceNotification,
              // Which updates it is: posted where a rule wants one of them.
              updateKinds: FeedUpdateKinds.resolve({
                named: data.workspaceNotification.updateKinds,
                ofType:
                  ALERT_EPISODE_FEED_UPDATE_KINDS[
                    data.alertEpisodeFeedEventType
                  ],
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
            alertEpisodeId: data.alertEpisodeId?.toString(),
          } as LogAttributes);
          logger.error(e, {
            projectId: data.projectId?.toString(),
            alertEpisodeId: data.alertEpisodeId?.toString(),
          } as LogAttributes);
        }
      };

      if (data.postWorkspaceNotificationLater) {
        data.postWorkspaceNotificationLater(post);
      } else {
        await post();
      }
    } catch (error) {
      logger.error("AlertEpisodeFeedService.createAlertEpisodeFeedItem", {
        projectId: data.projectId?.toString(),
        alertEpisodeId: data.alertEpisodeId?.toString(),
      } as LogAttributes);
      logger.error(error, {
        projectId: data.projectId?.toString(),
        alertEpisodeId: data.alertEpisodeId?.toString(),
      } as LogAttributes);

      // Its caller writes it again on a later run.
      if (data.throwIfNotWritten) {
        throw error;
      }

      // we dont want to throw the error here, as this is a non-critical operation
    }

    /*
     * Who is on the episode changed - an owner: its Created card says who
     * is on it now (#13787), whether or not the entry was written.
     */
    if (
      data.alertEpisodeId &&
      data.projectId &&
      ALERT_EPISODE_FEED_EVENTS_ON_CREATED_CARD.has(
        data.alertEpisodeFeedEventType,
      )
    ) {
      WorkspaceRecordAnnouncementCard.redrawInBackground({
        projectId: data.projectId,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        recordId: data.alertEpisodeId,
      });
    }
  }

  /*
   * Posts an entry to the record's Slack and Microsoft Teams channels,
   * opening with the author the entry names (FeedWorkspaceNotification).
   */
  @CaptureSpan()
  public async sendWorkspaceNotification(data: {
    projectId: ObjectID;
    alertEpisodeId: ObjectID;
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
          alertEpisodeId: data.alertEpisodeId,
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
