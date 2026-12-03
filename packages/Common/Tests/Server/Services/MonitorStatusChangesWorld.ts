import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorFeed from "../../../Models/DatabaseModels/MonitorFeed";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import WorkspaceNotificationLog from "../../../Models/DatabaseModels/WorkspaceNotificationLog";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorFeedService from "../../../Server/Services/MonitorFeedService";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import MonitorStatusTimelineService from "../../../Server/Services/MonitorStatusTimelineService";
import NetworkSiteService from "../../../Server/Services/NetworkSiteService";
import WorkspaceNotificationLogService from "../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import MonitorStatusChangeFollowUp from "../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import BlockedProjectNotifications from "../../../Server/Utils/Notification/BlockedProjectNotifications";
import SlackUtil from "../../../Server/Utils/Workspace/Slack/Slack";
import { WorkspaceSendMessageResponse } from "../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRecordOwners from "../../../Server/Utils/Workspace/WorkspaceRecordOwners";
import URL from "../../../Types/API/URL";
import Color from "../../../Types/Color";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleCondition from "../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import MonitorNotificationRule from "../../../Types/Workspace/NotificationRules/NotificationRuleTypes/MonitorNotificationRule";
import WorkspaceMessagePayload, {
  WorkspacePayloadMarkdown,
} from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { idsOfCondition } from "./WorkspaceSummaryWindowWorld";
import { jest } from "@jest/globals";

/*
 * A PROJECT WITH SLACK CONNECTED, ITS MONITOR RULES, AND MANY MONITORS -
 * DRIVEN THROUGH THE REAL STATUS CHANGES, FEED ITEMS, RULE MATCHING AND
 * POSTS (#12330).
 *
 * Everything between a monitor's status changing and Slack being sent a
 * message is the real code: MonitorService.changeMonitorStatus,
 * MonitorStatusTimelineService.create and what follows it, the monitor's
 * feed items, WorkspaceNotificationRuleService's rule matching, channels,
 * posts and Notification Logs. Only the database is in memory - the
 * monitors and their status timelines, the statuses, the rules, the
 * connection, the feed and the logs - and the far ends are fakes that
 * record what they are sent: Slack, and the network-site bridge.
 */

export const PROJECT_ID: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-000000000001",
);
export const DASHBOARD_URL: string = "https://oneuptime.example/dashboard";

export const OPERATIONAL: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-0000000000a1",
);
export const UNDER_MAINTENANCE: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-0000000000a2",
);
export const DEGRADED: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-0000000000a3",
);
export const OFFLINE: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-0000000000a4",
);

export const STATUS_NAMES: Record<string, string> = {
  [OPERATIONAL.toString()]: "Operational",
  [UNDER_MAINTENANCE.toString()]: "Under Maintenance",
  [DEGRADED.toString()]: "Degraded",
  [OFFLINE.toString()]: "Offline",
};

export const TEAM_A_LABEL: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-0000000000b1",
);

export const PERSON_ID: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-0000000000c1",
);

export const MONITOR_CHANNEL_RULE_ID: string =
  "12330000-0000-4000-8000-0000000000d1";

export interface WorldMonitor {
  id: ObjectID;
  number: number;
  name: string;
  labelIds: Array<ObjectID>;
  ownChannels: Array<NotificationRuleWorkspaceChannel>;
}

// What Slack was sent: one payload, as the sender was handed it.
export interface SlackPost {
  channel: string;
  text: string;
  payload: WorkspaceMessagePayload;
}

// A row the world's database was asked to write.
export interface FeedItemWritten {
  monitorId: string;
  markdown: string;
  moreInformation: string;
  userId: string | undefined;
}

export interface BridgeCall {
  monitorIds: Array<string>;
  monitorStatusId: string;
}

export function monitorIdOf(n: number): ObjectID {
  return new ObjectID(
    `12330000-0000-4000-a000-${n.toString().padStart(12, "0")}`,
  );
}

export function monitorLinkOf(n: number): string {
  return `${DASHBOARD_URL}/${PROJECT_ID.toString()}/monitors/${monitorIdOf(n).toString()}`;
}

export default class MonitorStatusChangesWorld {
  public monitors: Map<string, WorldMonitor> = new Map<string, WorldMonitor>();
  public rules: Array<WorkspaceNotificationRule> = [];

  // Every status timeline row written, in order.
  public timelines: Array<MonitorStatusTimeline> = [];

  public slackPosts: Array<SlackPost> = [];
  public feedItems: Array<FeedItemWritten> = [];
  public logRows: Array<WorkspaceNotificationLog> = [];
  public bridgeCalls: Array<BridgeCall> = [];

  // Monitors whose status changes wait in their line (MonitorStatusChangeFollowUp).
  public queuedMonitors: Set<string> = new Set<string>();
  // Monitors whose messages are held for their Created message.
  public heldMonitors: Set<string> = new Set<string>();
  public keptPosts: Array<() => Promise<void>> = [];

  // What happened, in order: "create:<n>", "feed:<n>", "bridge", "slack:<channel>".
  public events: Array<string> = [];

  /*
   * Each read of monitors' current statuses (changeMonitorStatus's first,
   * #12189): how many monitors it named.
   */
  public currentStatusReads: Array<number> = [];

  private rowNumber: number = 0;

  public addMonitors(
    count: number,
    options?: {
      // Every nth monitor carries the Team A label.
      teamAEvery?: number | undefined;
      // Every nth monitor has a Slack channel of its own.
      ownChannelEvery?: number | undefined;
    },
  ): Array<ObjectID> {
    const ids: Array<ObjectID> = [];
    const start: number = this.monitors.size + 1;

    for (let n: number = start; n < start + count; n++) {
      const monitor: WorldMonitor = {
        id: monitorIdOf(n),
        number: n,
        name: `Monitor ${n}`,
        labelIds:
          options?.teamAEvery && n % options.teamAEvery === 0
            ? [TEAM_A_LABEL]
            : [],
        ownChannels:
          options?.ownChannelEvery && n % options.ownChannelEvery === 0
            ? [
                {
                  id: `C-MONITOR-${n}`,
                  name: `monitor-${n}`,
                  workspaceType: WorkspaceType.Slack,
                  // The rule that opened a channel for each monitor.
                  notificationRuleId: MONITOR_CHANNEL_RULE_ID,
                },
              ]
            : [],
      };

      this.monitors.set(monitor.id.toString(), monitor);
      ids.push(monitor.id);
    }

    return ids;
  }

  // A Slack rule for monitors, posting to an existing channel.
  public addRule(data: {
    channelName: string;
    filters?: Array<NotificationRuleCondition> | undefined;
  }): void {
    const rule: WorkspaceNotificationRule = new WorkspaceNotificationRule();
    rule._id = ObjectID.generate().toString();
    rule.projectId = PROJECT_ID;
    rule.workspaceType = WorkspaceType.Slack;
    rule.eventType = NotificationRuleEventType.Monitor;
    rule.name = `Post to #${data.channelName}`;

    const notificationRule: MonitorNotificationRule = {
      _type: "MonitorNotificationRule",
      filterCondition: FilterCondition.All,
      filters: data.filters || [],
      shouldPostToExistingChannel: true,
      existingChannelNames: data.channelName,
    };

    rule.notificationRule = notificationRule;
    this.rules.push(rule);
  }

  // The monitor's status now: its row with no end.
  public currentStatusOf(monitorId: ObjectID): string | null {
    const current: MonitorStatusTimeline | undefined = this.timelines.find(
      (row: MonitorStatusTimeline): boolean => {
        return (
          row.monitorId?.toString() === monitorId.toString() && !row.endsAt
        );
      },
    );

    return current?.monitorStatusId?.toString() || null;
  }

  // Puts a monitor in a status without anything following: its history.
  public putInStatus(monitorId: ObjectID, statusId: ObjectID): void {
    this.writeTimeline({
      monitorId: monitorId,
      monitorStatusId: statusId,
      startsAt: new Date("2026-12-01T00:00:00.000Z"),
    });
  }

  public postsTo(channel: string): Array<SlackPost> {
    return this.slackPosts.filter((post: SlackPost): boolean => {
      return post.channel === channel;
    });
  }

  // How many messages each channel was sent.
  public postsByChannel(): Record<string, number> {
    const counts: Record<string, number> = {};

    for (const post of this.slackPosts) {
      counts[post.channel] = (counts[post.channel] || 0) + 1;
    }

    return counts;
  }

  // The Notification Logs rows of a monitor.
  public logRowsOf(monitorId: ObjectID): Array<WorkspaceNotificationLog> {
    return this.logRows.filter((row: WorkspaceNotificationLog): boolean => {
      return row.monitorId?.toString() === monitorId.toString();
    });
  }

  public install(): void {
    jest
      .spyOn(DatabaseConfig, "getDashboardUrl")
      .mockResolvedValue(URL.fromString(DASHBOARD_URL));

    jest
      .spyOn(BlockedProjectNotifications, "isBlocked")
      .mockResolvedValue(false);

    // The monitor's line: empty but for the monitors said to have one.
    jest
      .spyOn(MonitorStatusChangeFollowUp, "queue")
      .mockImplementation((async (statusChange: {
        monitorId: ObjectID;
      }): Promise<boolean> => {
        return this.queuedMonitors.has(statusChange.monitorId.toString());
      }) as never);

    // A monitor still being created holds its messages back for its Created message.
    jest
      .spyOn(WorkspaceCreatedMessageFirst, "keep")
      .mockImplementation((async (data: {
        record: { monitorId?: ObjectID };
        post: () => Promise<void>;
      }): Promise<boolean> => {
        if (
          data.record.monitorId &&
          this.heldMonitors.has(data.record.monitorId.toString())
        ) {
          this.keptPosts.push(data.post);
          return true;
        }

        return false;
      }) as never);

    jest
      .spyOn(WorkspaceRecordOwners, "getOwnerIds")
      .mockResolvedValue([] as never);

    this.installStatusTimelines();
    this.installMonitors();
    this.installWorkspace();
  }

  private writeTimeline(data: {
    monitorId: ObjectID;
    monitorStatusId: ObjectID;
    startsAt?: Date | undefined;
    createdByUserId?: ObjectID | undefined;
    isOwnerNotified?: boolean | undefined;
    rootCause?: string | undefined;
  }): MonitorStatusTimeline {
    for (const row of this.timelines) {
      if (
        row.monitorId?.toString() === data.monitorId.toString() &&
        !row.endsAt
      ) {
        row.endsAt = data.startsAt || new Date();
      }
    }

    this.rowNumber++;

    const row: MonitorStatusTimeline = new MonitorStatusTimeline();
    row._id = `12330000-0000-4000-b000-${this.rowNumber
      .toString()
      .padStart(12, "0")}`;
    row.projectId = PROJECT_ID;
    row.monitorId = data.monitorId;
    row.monitorStatusId = data.monitorStatusId;
    row.startsAt = data.startsAt || new Date();

    if (data.createdByUserId) {
      row.createdByUserId = data.createdByUserId;
    }

    if (data.isOwnerNotified !== undefined) {
      row.isOwnerNotified = data.isOwnerNotified;
    }

    if (data.rootCause) {
      row.rootCause = data.rootCause;
    }

    this.timelines.push(row);

    return row;
  }

  private installStatusTimelines(): void {
    const world: () => MonitorStatusChangesWorld =
      (): MonitorStatusChangesWorld => {
        return this;
      };

    /*
     * Every INSERT, by the service it is made through: a status timeline
     * row (with what its create hooks do: the row before it closed), a feed
     * item, a Notification Logs row. One mock for all three - each service
     * inherits DatabaseService's create, so spying on one of them would
     * hand back this same mock.
     */
    jest
      .spyOn(DatabaseService.prototype, "create")
      .mockImplementation(async function (
        this: unknown,
        createBy: CreateBy<never>,
      ): Promise<unknown> {
        if (this === MonitorStatusTimelineService) {
          return world().createTimeline(
            createBy as unknown as CreateBy<MonitorStatusTimeline>,
          );
        }

        if (this === MonitorFeedService) {
          return world().fileFeedItem(
            (createBy as unknown as CreateBy<MonitorFeed>).data,
          );
        }

        if (this === WorkspaceNotificationLogService) {
          const row: WorkspaceNotificationLog = (
            createBy as unknown as CreateBy<WorkspaceNotificationLog>
          ).data;
          world().logRows.push(row);
          return row;
        }

        throw new Error("The world writes no such rows.");
      } as never);

    // A monitor's latest status event.
    jest
      .spyOn(MonitorStatusTimelineService, "findOneBy")
      .mockImplementation((async (args: {
        query: { monitorId?: ObjectID };
      }): Promise<MonitorStatusTimeline | null> => {
        const monitorId: string | undefined = args.query.monitorId?.toString();
        const rows: Array<MonitorStatusTimeline> = this.timelines.filter(
          (row: MonitorStatusTimeline): boolean => {
            return row.monitorId?.toString() === monitorId;
          },
        );

        return rows[rows.length - 1] || null;
      }) as never);

    /*
     * The rows that have not ended: by monitor, the statuses
     * changeMonitorStatus reads first (getCurrentStatusIdsOfMonitors,
     * #12189); by row, which are still current, as the follow-up reads them.
     */
    jest
      .spyOn(MonitorStatusTimelineService, "findBy")
      .mockImplementation((async (args: {
        query: JSONObject;
        limit: number;
      }): Promise<Array<MonitorStatusTimeline>> => {
        if (args.query["monitorId"] !== undefined) {
          const monitorIds: Array<string> = idsOfCondition(
            args.query["monitorId"],
          );

          this.currentStatusReads.push(monitorIds.length);

          return this.timelines.filter(
            (row: MonitorStatusTimeline): boolean => {
              return (
                monitorIds.includes(row.monitorId!.toString().toLowerCase()) &&
                !row.endsAt
              );
            },
          );
        }

        this.events.push("read:still-current");

        const ids: Array<string> = idsOfCondition(args.query["_id"]);

        return this.timelines.filter((row: MonitorStatusTimeline): boolean => {
          return ids.includes(row.id!.toString()) && !row.endsAt;
        });
      }) as never);

    jest
      .spyOn(MonitorStatusService, "findOneBy")
      .mockImplementation((async (args: {
        query: { _id?: string; isOperationalState?: boolean };
      }): Promise<MonitorStatus | null> => {
        // The project's operational status, or the one asked for by its id.
        const id: string = args.query.isOperationalState
          ? OPERATIONAL.toString()
          : args.query._id?.toString() || "";
        const status: MonitorStatus = new MonitorStatus();
        status._id = id;
        status.name = STATUS_NAMES[id] || "";
        status.isOperationalState = id === OPERATIONAL.toString();
        status.isOfflineState = id === OFFLINE.toString();
        status.color = new Color("#123456");
        return status;
      }) as never);

    jest
      .spyOn(NetworkSiteService, "onMonitorStatusChanged")
      .mockImplementation((async (data: {
        monitorIds: Array<ObjectID>;
        monitorStatusId: ObjectID;
      }): Promise<void> => {
        this.events.push("bridge");
        this.bridgeCalls.push({
          monitorIds: data.monitorIds.map((id: ObjectID): string => {
            return id.toString();
          }),
          monitorStatusId: data.monitorStatusId.toString(),
        });
      }) as never);
  }

  // A monitor's feed item, filed.
  public fileFeedItem(feedItem: MonitorFeed): MonitorFeed {
    const monitor: WorldMonitor | undefined = this.monitors.get(
      feedItem.monitorId!.toString(),
    );

    this.events.push(`feed:${monitor?.number}`);
    this.feedItems.push({
      monitorId: feedItem.monitorId!.toString(),
      markdown: feedItem.feedInfoInMarkdown || "",
      moreInformation: feedItem.moreInformationInMarkdown || "",
      userId: feedItem.userId?.toString(),
    });

    return feedItem;
  }

  // A status timeline row, written as the create hooks write it.
  public createTimeline(
    createBy: CreateBy<MonitorStatusTimeline>,
  ): MonitorStatusTimeline {
    const data: MonitorStatusTimeline = createBy.data;
    const monitor: WorldMonitor | undefined = this.monitors.get(
      data.monitorId!.toString(),
    );

    this.events.push(`create:${monitor?.number}`);

    return this.writeTimeline({
      monitorId: data.monitorId!,
      monitorStatusId: data.monitorStatusId!,
      startsAt: data.startsAt,
      createdByUserId: createBy.props.userId,
      isOwnerNotified: data.isOwnerNotified,
      rootCause: data.rootCause,
    });
  }

  private installMonitors(): void {
    jest.spyOn(MonitorService, "findOneById").mockImplementation((async (args: {
      id: ObjectID;
    }): Promise<Monitor | null> => {
      const found: WorldMonitor | undefined = this.monitors.get(
        args.id.toString(),
      );

      if (!found) {
        return null;
      }

      const monitor: Monitor = new Monitor();
      monitor._id = found.id.toString();
      monitor.projectId = PROJECT_ID;
      monitor.name = found.name;
      monitor.labels = found.labelIds.map((labelId: ObjectID): Label => {
        const label: Label = new Label();
        label._id = labelId.toString();
        return label;
      });
      monitor.postUpdatesToWorkspaceChannels = found.ownChannels;

      const currentStatusId: string | null = this.currentStatusOf(found.id);

      if (currentStatusId) {
        monitor.currentMonitorStatusId = new ObjectID(currentStatusId);
      }

      return monitor;
    }) as never);
  }

  private installWorkspace(): void {
    const projectAuth: WorkspaceProjectAuthToken =
      new WorkspaceProjectAuthToken();
    projectAuth.projectId = PROJECT_ID;
    projectAuth.workspaceType = WorkspaceType.Slack;
    projectAuth.authToken = "xoxb-12330";
    projectAuth.workspaceProjectId = "T12330";
    projectAuth.miscData = {
      teamId: "T12330",
      teamName: "OneUptime",
      botUserId: "B12330",
    } as never;

    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
      .mockResolvedValue([projectAuth]);

    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
      .mockResolvedValue(projectAuth);

    jest
      .spyOn(WorkspaceNotificationRuleService, "findBy")
      .mockImplementation((async (args: {
        query: JSONObject;
      }): Promise<Array<WorkspaceNotificationRule>> => {
        return this.rules.filter((rule: WorkspaceNotificationRule): boolean => {
          return (
            (!args.query["workspaceType"] ||
              rule.workspaceType === args.query["workspaceType"]) &&
            (!args.query["eventType"] ||
              rule.eventType === args.query["eventType"])
          );
        });
      }) as never);

    jest.spyOn(SlackUtil, "sendMessage").mockImplementation((async (data: {
      workspaceMessagePayload: WorkspaceMessagePayload;
    }): Promise<WorkspaceSendMessageResponse> => {
      const payload: WorkspaceMessagePayload = data.workspaceMessagePayload;
      const channels: Array<string> = [
        ...payload.channelIds,
        ...payload.channelNames,
      ];

      const text: string = payload.messageBlocks
        .map((block: unknown): string => {
          return (block as WorkspacePayloadMarkdown).text || "";
        })
        .join("\n");

      for (const channel of channels) {
        this.events.push(`slack:${channel}`);
        this.slackPosts.push({
          channel: channel,
          text: text,
          payload: payload,
        });
      }

      return {
        workspaceType: WorkspaceType.Slack,
        threads: channels.map((channel: string) => {
          return {
            channel: {
              id: channel,
              name: channel,
              workspaceType: WorkspaceType.Slack,
            },
            threadId: `${channel}-${this.slackPosts.length}`,
          };
        }),
        errors: [],
      };
    }) as never);
  }
}
