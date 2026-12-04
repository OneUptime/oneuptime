import { Blue500 } from "../../Types/BrandColors";
import Color from "../../Types/Color";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import { LogRetentionKind } from "../../Types/Retention/LogRetention";
import { IsBillingEnabled } from "../EnvironmentConfig";
import logger, { LogAttributes } from "../Utils/Logger";
import { ServerLogRetentionOfTable } from "./DatabaseService";
import ProjectReferencesService from "./ProjectReferencesService";
import MonitorFeed, {
  MonitorFeedEventType,
} from "../../Models/DatabaseModels/MonitorFeed";
import WorkspaceNotificationRuleService, {
  WorkspaceMarkdownNotification,
  WorkspaceMarkdownNotificationOfMany,
} from "./WorkspaceNotificationRuleService";
import FeedWorkspaceNotificationUtil, {
  FeedWorkspaceAuthor,
  FeedWorkspaceNotification,
} from "../Utils/Feed/FeedWorkspaceNotification";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";

export class Service extends ProjectReferencesService<MonitorFeed> {
  public constructor() {
    super(MonitorFeed);

    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }
  }

  /*
   * Kept as long as the server's master admin sets for monitor status
   * history, on every installation, OneUptime Cloud's three years where
   * that is shorter; all of it until one is set (#12211,
   * Types/Retention/MonitorStatusHistoryRetention).
   */
  public override get serverLogRetention(): ServerLogRetentionOfTable {
    return {
      kind: LogRetentionKind.MonitorStatusHistory,
      columnName: "createdAt",
    };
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
  public async createMonitorFeedItem(data: {
    monitorId: ObjectID;
    feedInfoInMarkdown: string;
    monitorFeedEventType: MonitorFeedEventType;
    projectId: ObjectID;
    moreInformationInMarkdown?: string | undefined;
    displayColor?: Color | undefined;
    userId?: ObjectID | undefined;
    postedAt?: Date | undefined;
    // Posted to Slack and Microsoft Teams too (FeedWorkspaceNotification).
    workspaceNotification?: FeedWorkspaceNotification | undefined;
  }): Promise<void> {
    try {
      logger.debug("MonitorFeedService.createMonitorFeedItem", {
        projectId: data.projectId?.toString(),
        monitorId: data.monitorId?.toString(),
      } as LogAttributes);
      logger.debug(data, {
        projectId: data.projectId?.toString(),
        monitorId: data.monitorId?.toString(),
      } as LogAttributes);

      const monitorFeed: MonitorFeed = new MonitorFeed();

      if (!data.monitorId) {
        throw new BadDataException("Monitor ID is required");
      }

      if (!data.feedInfoInMarkdown) {
        throw new BadDataException("Log in markdown is required");
      }

      if (!data.monitorFeedEventType) {
        throw new BadDataException("Monitor log event is required");
      }

      if (!data.projectId) {
        throw new BadDataException("Project ID is required");
      }

      if (!data.displayColor) {
        data.displayColor = Blue500;
      }

      monitorFeed.displayColor = data.displayColor;
      monitorFeed.monitorId = data.monitorId;
      monitorFeed.feedInfoInMarkdown = data.feedInfoInMarkdown;
      monitorFeed.monitorFeedEventType = data.monitorFeedEventType;
      monitorFeed.projectId = data.projectId;

      /*
       * Filed when asked, else now: "Monitor Created" is filed when the
       * monitor's create began, so it stays the first line of its feed
       * although its owners are written before it (#11188). A time asked
       * for used to be dropped, leaving the entry with none.
       */
      monitorFeed.postedAt = data.postedAt || OneUptimeDate.getCurrentDate();

      if (data.userId) {
        monitorFeed.userId = data.userId;
      }

      if (data.moreInformationInMarkdown) {
        monitorFeed.moreInformationInMarkdown = data.moreInformationInMarkdown;
      }

      const createdMonitorFeed: MonitorFeed = await this.create({
        data: monitorFeed,
        props: {
          isRoot: true,
        },
      });

      logger.debug("Monitor Feed created", {
        projectId: data.projectId?.toString(),
        monitorId: data.monitorId?.toString(),
      } as LogAttributes);
      logger.debug(createdMonitorFeed, {
        projectId: data.projectId?.toString(),
        monitorId: data.monitorId?.toString(),
      } as LogAttributes);

      try {
        // send notification to slack and teams
        if (
          data.workspaceNotification &&
          data.workspaceNotification?.sendWorkspaceNotification
        ) {
          await this.sendWorkspaceNotification({
            projectId: data.projectId,
            monitorId: data.monitorId,
            feedInfoInMarkdown: data.feedInfoInMarkdown,
            workspaceNotification: data.workspaceNotification,
            author: FeedWorkspaceNotificationUtil.getAuthor({
              workspaceNotification: data.workspaceNotification,
              userId: data.userId,
            }),
          });
        }
      } catch (e) {
        logger.error("Error in sending notification to slack and teams", {
          projectId: data.projectId?.toString(),
          monitorId: data.monitorId?.toString(),
        } as LogAttributes);
        logger.error(e, {
          projectId: data.projectId?.toString(),
          monitorId: data.monitorId?.toString(),
        } as LogAttributes);

        // we dont throw this error as it is not a critical error
      }
    } catch (e) {
      logger.error("Error in creating monitor feed", {
        projectId: data.projectId?.toString(),
        monitorId: data.monitorId?.toString(),
      } as LogAttributes);
      logger.error(e, {
        projectId: data.projectId?.toString(),
        monitorId: data.monitorId?.toString(),
      } as LogAttributes);

      // we dont throw this error as it is not a critical error
    }
  }

  /*
   * Posts an entry to the record's Slack and Microsoft Teams channels,
   * opening with the author the entry names (FeedWorkspaceNotification).
   */
  @CaptureSpan()
  public async sendWorkspaceNotification(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    feedInfoInMarkdown: string;
    workspaceNotification: FeedWorkspaceNotification;
    // Who the message opens with (FeedWorkspaceNotificationUtil.getAuthor).
    author?: FeedWorkspaceAuthor | undefined;
  }): Promise<void> {
    return await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      this.getWorkspaceMarkdownNotification(data),
    );
  }

  /*
   * An entry's message, as it is posted to the monitor's Slack and
   * Microsoft Teams channels on its own (sendWorkspaceNotification).
   */
  public getWorkspaceMarkdownNotification(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    feedInfoInMarkdown: string;
    workspaceNotification: FeedWorkspaceNotification;
    author?: FeedWorkspaceAuthor | undefined;
  }): WorkspaceMarkdownNotification {
    return {
      projectId: data.projectId,
      notificationFor: {
        monitorId: data.monitorId,
      },
      feedInfoInMarkdown: data.feedInfoInMarkdown,
      notificationText: data.workspaceNotification.notificationText,
      workspaceNotification:
        FeedWorkspaceNotificationUtil.toWorkspaceNotification({
          workspaceNotification: data.workspaceNotification,
          author: data.author,
        }),
    };
  }

  /*
   * The entries of many monitors that one change made, posted together:
   * each channel told once of every monitor it would have heard of
   * (WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether,
   * #12330). Their feed items are filed on their own, as each is made.
   */
  @CaptureSpan()
  public async sendWorkspaceNotificationsTogether<
    TNotification extends WorkspaceMarkdownNotificationOfMany,
  >(data: {
    projectId: ObjectID;
    notifications: Array<TNotification>;
    getMarkdownOfMany: (notifications: Array<TNotification>) => string;
  }): Promise<void> {
    return await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether(
      data,
    );
  }
}

export default new Service();
