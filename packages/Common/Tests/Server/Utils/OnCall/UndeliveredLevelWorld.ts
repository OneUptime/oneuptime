import { jest } from "@jest/globals";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import UserOnCallLog from "../../../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../../../Models/DatabaseModels/UserOnCallLogTimeline";
import Redis from "../../../../Server/Infrastructure/Redis";
import OnCallDutyPolicyExecutionLogService from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import UserNotificationRuleService from "../../../../Server/Services/UserNotificationRuleService";
import UserOnCallLogTimelineService from "../../../../Server/Services/UserOnCallLogTimelineService";
import { OnCallEscalationAdvanceResult } from "../../../../Server/Utils/OnCall/OnCallEscalationAdvance";
import OnCallLevelsInFlight, {
  OnCallLevelInFlight,
} from "../../../../Server/Utils/OnCall/OnCallLevelsInFlight";
import OnCallMoveOnsInFlight, {
  OnCallMoveOnInFlight,
} from "../../../../Server/Utils/OnCall/OnCallMoveOnsInFlight";
import {
  recordProviderReport,
  recordSendResult,
  STUCK_NOTIFICATION_STATUS_MESSAGE,
  writeNotificationStatusWhileStill,
} from "../../../../Server/Utils/OnCall/OnCallNotificationStatus";
import OnCallUndeliveredLevel from "../../../../Server/Utils/OnCall/OnCallUndeliveredLevel";
import ObjectID from "../../../../Types/ObjectID";
import { OnCallPageNotificationEvent } from "../../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import OnCallDutyPolicyStatus from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import UserNotificationExecutionStatus from "../../../../Types/UserNotification/UserNotificationExecutionStatus";
import UserNotificationStatus from "../../../../Types/UserNotification/UserNotificationStatus";
import EmptyLevelWorld, { Reach } from "./EmptyLevelWorld";
import { nextId, PROJECT_ID } from "./PassOnWorld";
import { FakeRow, matchesQuery } from "./OnCallResolverTestHarness";
import {
  UpdateOneByInput,
  updateNotificationWhileStill,
} from "../../TestingUtils/OnCallTimelineRows";

/*
 * AN ON-CALL POLICY WHOSE PAGES ARE REPORTED UNDELIVERED, IN MEMORY, DRIVEN
 * THROUGH THE REAL CODE (Types/OnCallDutyPolicy/OnCallUndeliveredLevel,
 * #12945).
 *
 * EmptyLevelWorld's run - its levels, its people's pages, the one claim
 * that moves it on - with what a page sends: each person's page writes the
 * notifications their own On-Call Rules send as it starts (one SMS, unless
 * a test says), accepted by their provider (Sent). A provider's later
 * report is written as the SMS, call, WhatsApp and push callbacks write it
 * (OnCallNotificationStatus.recordProviderReport), and the notification's
 * own update hook - the real one - runs on what landed, as a person's page
 * completing runs its own (PassOnWorld). Both hooks look at the level again
 * in the background (OnCallUndeliveredLevel.checkInBackground); `settle`
 * waits for every look to be done.
 *
 * The cache that says whether a level is paging still, or a move of its
 * run is under way (OnCallLevelsInFlight, OnCallMoveOnsInFlight), is held
 * here too, and can be down, or fail to read. What the hook tells the
 * record's feed of a notification is kept (feed); the feed's own words are
 * tested on their own (OnCallFeedText).
 */

// A notification a person's page sends, and what its provider said first.
export interface PlannedNotification {
  channel: "SMS" | "Call" | "Email" | "Push" | "WhatsApp";
  status?: UserNotificationStatus | undefined;
  statusMessage?: string | undefined;
}

// What a carrier reports of an SMS it could not deliver.
export const SMS_UNDELIVERED_MESSAGE: string =
  "SMS could not be delivered. Twilio error 30003: Unreachable destination handset.";

type AnyFunction = (...args: Array<any>) => any;

function sameKey(a: unknown, b: unknown): boolean {
  return (
    String(a || "")
      .toLowerCase()
      .trim() ===
    String(b || "")
      .toLowerCase()
      .trim()
  );
}

// The column of a notification that names the method it went out by.
function setChannel(
  notification: UserOnCallLogTimeline,
  channel: PlannedNotification["channel"],
): void {
  const methodId: ObjectID = nextId();

  switch (channel) {
    case "Call":
      notification.userCallId = methodId;
      break;
    case "Email":
      notification.userEmailId = methodId;
      break;
    case "Push":
      notification.userPushId = methodId;
      break;
    case "WhatsApp":
      notification.userWhatsAppId = methodId;
      break;
    case "SMS":
    default:
      notification.userSmsId = methodId;
      break;
  }
}

function getChannel(
  notification: UserOnCallLogTimeline,
): PlannedNotification["channel"] {
  if (notification.userCallId) {
    return "Call";
  }

  if (notification.userEmailId) {
    return "Email";
  }

  if (notification.userPushId) {
    return "Push";
  }

  if (notification.userWhatsAppId) {
    return "WhatsApp";
  }

  return "SMS";
}

export default class UndeliveredLevelWorld extends EmptyLevelWorld {
  // What each person's page sends as it starts; one SMS, Sent, when not said.
  public planned: Record<string, Array<PlannedNotification>> = {};
  // The cache: connected, readable, and taking what is kept.
  public isCacheConnected: boolean = true;
  public isCacheReadable: boolean = true;
  public isCacheWritable: boolean = true;
  public levelsInFlight: Map<string, OnCallLevelInFlight> = new Map();
  public moveOnsInFlight: Map<string, OnCallMoveOnInFlight> = new Map();
  // Every look at a level, as it was asked for.
  public checks: Array<Promise<Array<OnCallEscalationAdvanceResult>>> = [];
  // What the notification hook told the record's feed of.
  public feed: Array<{ userId: string; event: OnCallPageNotificationEvent }> =
    [];
  // Called as each person's page is written, before the next is paged.
  public onPageWritten: ((log: UserOnCallLog) => Promise<void>) | null = null;

  public override install(): void {
    super.install();

    this.installNotifications();
    this.installReports();
    this.installCache();
    this.installRunWrites();
    this.installChecks();
  }

  // A person's page writes what their own rules send, as it starts.
  private installNotifications(): void {
    const base: AnyFunction | undefined = (
      UserNotificationRuleService.startUserNotificationRulesExecution as unknown as {
        getMockImplementation: () => AnyFunction | undefined;
      }
    ).getMockImplementation();

    jest
      .spyOn(UserNotificationRuleService, "startUserNotificationRulesExecution")
      .mockImplementation((async (
        userId: ObjectID,
        options: Record<string, unknown>,
      ) => {
        await base!(userId, options);

        const log: UserOnCallLog = this.logs[this.logs.length - 1]!;
        const isReachable: boolean =
          (this.reach[userId.toString()] || Reach.Reachable) ===
          Reach.Reachable;
        const planned: Array<PlannedNotification> =
          this.planned[userId.toString()] ||
          (isReachable ? [{ channel: "SMS" }] : []);

        for (const plan of planned) {
          const notification: UserOnCallLogTimeline =
            new UserOnCallLogTimeline();
          notification.id = nextId();
          notification.projectId = PROJECT_ID;
          notification.userId = userId;
          notification.userNotificationLogId = log.id!;
          notification.onCallDutyPolicyExecutionLogId =
            log.onCallDutyPolicyExecutionLogId!;
          notification.onCallDutyPolicyExecutionLogTimelineId =
            log.onCallDutyPolicyExecutionLogTimelineId!;

          if (log.onCallDutyPolicyEscalationRuleId) {
            notification.onCallDutyPolicyEscalationRuleId =
              log.onCallDutyPolicyEscalationRuleId;
          }

          if (log.triggeredByIncidentId) {
            notification.triggeredByIncidentId = log.triggeredByIncidentId;
          }

          notification.userNotificationEventType =
            log.userNotificationEventType!;
          notification.status = plan.status || UserNotificationStatus.Sent;
          notification.statusMessage =
            plan.statusMessage || `${plan.channel} sent.`;
          notification.version = 1;
          notification.createdAt = new Date(this.clock);
          setChannel(notification, plan.channel);

          this.deliveries.push(notification);
        }

        if (this.onPageWritten) {
          await this.onPageWritten(log);
        }
      }) as never);

    jest
      .spyOn(UserOnCallLogTimelineService, "findBy")
      .mockImplementation((async (data: { query: Record<string, unknown> }) => {
        return this.deliveries.filter((row: UserOnCallLogTimeline) => {
          return matchesQuery(data.query, row as unknown as FakeRow);
        });
      }) as never);
  }

  /*
   * A report lands as Postgres lands it - only while the notification still
   * holds the status and the version read - and then the notification's own
   * update hook runs on it, as DatabaseService runs it. What the hook tells
   * the record's feed is kept; the rest of what it does elsewhere is not
   * this world's.
   */
  private installReports(): void {
    const service: Record<string, AnyFunction> =
      UserOnCallLogTimelineService as unknown as Record<string, AnyFunction>;

    jest.spyOn(service, "addNotificationToFeed").mockImplementation((async (
      notification: UserOnCallLogTimeline,
      event: OnCallPageNotificationEvent,
    ) => {
      this.feed.push({
        userId: notification.userId?.toString() || "",
        event: event,
      });
    }) as never);

    for (const elsewhere of [
      "refreshStepNotificationChannels",
      "recordTimeToSend",
      "noteDelivered",
    ]) {
      jest.spyOn(service, elsewhere).mockImplementation((async () => {
        return undefined;
      }) as never);
    }

    jest
      .spyOn(UserOnCallLogTimelineService, "updateOneBy")
      .mockImplementation((async (data: UpdateOneByInput) => {
        const notification: UserOnCallLogTimeline | undefined =
          this.deliveries.find((row: UserOnCallLogTimeline) => {
            return sameKey(row._id, data.query["_id"]);
          });

        if (!notification) {
          return 0;
        }

        const statusBefore: UserNotificationStatus | undefined =
          notification.status;
        const written: number = updateNotificationWhileStill(
          notification,
          data,
        );

        if (written > 0) {
          await service["onUpdateSuccess"]!.call(
            UserOnCallLogTimelineService,
            {
              updateBy: {
                query: { _id: notification.id!.toString() },
                data: data.data,
                props: { isRoot: true },
              },
              carryForward: {
                statusBeforeUpdate: {
                  [notification.id!.toString()]: statusBefore,
                },
              },
            },
            [notification.id!],
          );
        }

        return written;
      }) as never);
  }

  // The cache that keeps levels paging and moves under way.
  private installCache(): void {
    jest.spyOn(Redis, "isConnected").mockImplementation(() => {
      return this.isCacheConnected;
    });

    type CacheTable<T> = Map<string, T>;

    const install: <T>(
      target: {
        read: AnyFunction;
        keep: AnyFunction;
        forget: AnyFunction;
      },
      table: () => CacheTable<T>,
    ) => void = <T>(
      target: { read: AnyFunction; keep: AnyFunction; forget: AnyFunction },
      table: () => CacheTable<T>,
    ): void => {
      jest.spyOn(target, "read").mockImplementation((async (
        runIds: Array<ObjectID | null | undefined>,
        options?: { throwOnError?: boolean | undefined },
      ) => {
        const found: Map<string, T> = new Map<string, T>();

        if (!this.isCacheConnected || !this.isCacheReadable) {
          if (options?.throwOnError) {
            throw new Error("The cache could not be read.");
          }

          return found;
        }

        for (const runId of runIds) {
          const kept: T | undefined = runId
            ? table().get(runId.toString())
            : undefined;

          if (runId && kept) {
            found.set(runId.toString(), kept);
          }
        }

        return found;
      }) as never);

      jest.spyOn(target, "keep").mockImplementation((async (
        runId: ObjectID | null | undefined,
        value: T,
      ) => {
        if (runId && this.isCacheConnected && this.isCacheWritable) {
          table().set(runId.toString(), value);
        }
      }) as never);

      jest.spyOn(target, "forget").mockImplementation((async (
        runId: ObjectID | null | undefined,
      ) => {
        if (runId && this.isCacheConnected && this.isCacheWritable) {
          table().delete(runId.toString());
        }
      }) as never);
    };

    install<OnCallLevelInFlight>(
      OnCallLevelsInFlight as unknown as {
        read: AnyFunction;
        keep: AnyFunction;
        forget: AnyFunction;
      },
      () => {
        return this.levelsInFlight;
      },
    );

    install<OnCallMoveOnInFlight>(
      OnCallMoveOnsInFlight as unknown as {
        read: AnyFunction;
        keep: AnyFunction;
        forget: AnyFunction;
      },
      () => {
        return this.moveOnsInFlight;
      },
    );
  }

  /*
   * The run's own atomic UPDATE ... WHERE, as Postgres runs it: on its id,
   * while it is still at the status and the moment the statement names
   * (setEscalationWaitOfLevel, giveBackEscalationAdvance).
   */
  private installRunWrites(): void {
    jest
      .spyOn(OnCallDutyPolicyExecutionLogService as never, "getRepository")
      .mockReturnValue({
        update: async (
          criteria: Record<string, unknown>,
          data: Record<string, unknown>,
        ) => {
          const run: OnCallDutyPolicyExecutionLog | undefined = this.runs.find(
            (row: OnCallDutyPolicyExecutionLog) => {
              return (
                sameKey(row._id, criteria["_id"]) &&
                (!("status" in criteria) ||
                  row.status === criteria["status"]) &&
                (!("lastEscalationRuleExecutedAt" in criteria) ||
                  new Date(row.lastEscalationRuleExecutedAt!).getTime() ===
                    new Date(
                      criteria["lastEscalationRuleExecutedAt"] as Date,
                    ).getTime())
              );
            },
          );

          if (!run) {
            return { affected: 0 };
          }

          Object.assign(run, data);

          if (data["status"]) {
            this.runStatuses.push(data["status"] as OnCallDutyPolicyStatus);
          }

          return { affected: 1 };
        },
      } as never);
  }

  // Every look at a level is kept, to be waited for.
  private installChecks(): void {
    const check: AnyFunction = OnCallUndeliveredLevel.check.bind(
      OnCallUndeliveredLevel,
    );

    jest.spyOn(OnCallUndeliveredLevel, "check").mockImplementation(((data: {
      userOnCallLogIds: Array<ObjectID>;
    }) => {
      const look: Promise<Array<OnCallEscalationAdvanceResult>> = check(data);
      this.checks.push(look);
      return look;
    }) as never);
  }

  // ---- what happens ------------------------------------------------------

  // Waits for every look at a level, and every look those asked for.
  public async settle(): Promise<Array<OnCallEscalationAdvanceResult>> {
    const results: Array<OnCallEscalationAdvanceResult> = [];

    while (this.checks.length > 0) {
      const looks: Array<Promise<Array<OnCallEscalationAdvanceResult>>> =
        this.checks.splice(0);

      for (const found of await Promise.all(looks)) {
        results.push(...found);
      }
    }

    return results;
  }

  // Time passes, and nothing else: the worker does not tick.
  public wait(minutes: number): void {
    this.clock = new Date(this.clock.getTime() + minutes * 60 * 1000);
  }

  // A person's latest notification by a channel.
  public notificationOf(
    userId: ObjectID,
    channel: PlannedNotification["channel"] = "SMS",
  ): UserOnCallLogTimeline {
    const found: Array<UserOnCallLogTimeline> = this.deliveries.filter(
      (row: UserOnCallLogTimeline) => {
        return sameKey(row.userId, userId) && getChannel(row) === channel;
      },
    );

    if (found.length === 0) {
      throw new Error(`${userId.toString()} has no ${channel} notification.`);
    }

    return found[found.length - 1]!;
  }

  /*
   * Their provider reports how a person's latest notification by a channel
   * went, as its callback writes it - undelivered (Error) unless it says;
   * `null` for a report that says so in its message only (delivered, a
   * call answered) - then every look at a level it asked for is done.
   */
  public async report(data: {
    userId: ObjectID;
    channel?: PlannedNotification["channel"] | undefined;
    status?: UserNotificationStatus | null | undefined;
    statusMessage?: string | undefined;
  }): Promise<Array<OnCallEscalationAdvanceResult>> {
    return await this.reportOn(
      this.notificationOf(data.userId, data.channel || "SMS"),
      data,
    );
  }

  // The same, of one notification.
  public async reportOn(
    notification: UserOnCallLogTimeline,
    data: {
      status?: UserNotificationStatus | null | undefined;
      statusMessage?: string | undefined;
    } = {},
  ): Promise<Array<OnCallEscalationAdvanceResult>> {
    const status: UserNotificationStatus | undefined =
      data.status === null
        ? undefined
        : data.status || UserNotificationStatus.Error;

    await recordProviderReport({
      userOnCallLogTimelineId: notification.id!,
      status: status,
      statusMessage: data.statusMessage || SMS_UNDELIVERED_MESSAGE,
    });

    return await this.settle();
  }

  /*
   * The stuck check settles a person's notification still Sending, as it
   * does after STUCK_NOTIFICATION_AFTER_MINUTES (OnCallStuckNotifications).
   */
  public async settleAsStuck(
    userId: ObjectID,
    channel: PlannedNotification["channel"] = "SMS",
  ): Promise<Array<OnCallEscalationAdvanceResult>> {
    await writeNotificationStatusWhileStill({
      userOnCallLogTimelineId: this.notificationOf(userId, channel).id!,
      from: [UserNotificationStatus.Sending],
      status: UserNotificationStatus.Error,
      statusMessage: STUCK_NOTIFICATION_STATUS_MESSAGE,
    });

    return await this.settle();
  }

  // The send of a person's notification finishes - late, perhaps - as it writes it.
  public async sendResult(data: {
    userId: ObjectID;
    channel?: PlannedNotification["channel"] | undefined;
    isSent: boolean;
    statusMessage: string;
  }): Promise<Array<OnCallEscalationAdvanceResult>> {
    await recordSendResult({
      userOnCallLogTimelineId: this.notificationOf(
        data.userId,
        data.channel || "SMS",
      ).id!,
      isSent: data.isSent,
      statusMessage: data.statusMessage,
    });

    return await this.settle();
  }

  /*
   * The worker that sends a person's notifications finishes their page;
   * then every look at a level it asked for is done.
   */
  public async finishPage(
    userId?: ObjectID | undefined,
  ): Promise<Array<OnCallEscalationAdvanceResult>> {
    await this.deliver(userId);

    return await this.settle();
  }

  // A person's latest page.
  public pageOf(userId: ObjectID): UserOnCallLog {
    const pages: Array<UserOnCallLog> = this.logsOf(userId);

    if (pages.length === 0) {
      throw new Error(`${userId.toString()} was not paged.`);
    }

    return pages[pages.length - 1]!;
  }

  // Whether a person's latest page is done: Completed.
  public isPageDone(userId: ObjectID): boolean {
    return (
      this.pageOf(userId).status === UserNotificationExecutionStatus.Completed
    );
  }
}
