import crypto from "crypto";
import WorkspaceLiveMessage from "../../../Models/DatabaseModels/WorkspaceLiveMessage";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import CreateChannelNotificationRule from "../../../Types/Workspace/NotificationRules/CreateChannelNotificationRule";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageDestinationType,
} from "../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import WorkspaceChannelTopicSetting from "../../../Utils/Workspace/WorkspaceChannelTopicSetting";
import WorkspaceChannelTopicText from "../../../Utils/Workspace/WorkspaceChannelTopicText";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import WorkspaceLiveMessageService from "../../Services/WorkspaceLiveMessageService";
import WorkspaceNotificationRuleService from "../../Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../Services/WorkspaceProjectAuthTokenService";
import logger, { LogAttributes } from "../Logger";
import BlockedProjectNotifications from "../Notification/BlockedProjectNotifications";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceLiveMessages from "./LiveMessages/WorkspaceLiveMessages";
import MatrixRoomTopic from "./Matrix/MatrixRoomTopic";
import MattermostChannelHeader from "./Mattermost/MattermostChannelHeader";
import SlackChannelTopic from "./Slack/SlackChannelTopic";
import WorkspaceBase from "./WorkspaceBase";
import WorkspaceChannelTopicFacts, {
  WorkspaceChannelTopicRecord,
  WorkspaceChannelTopicRecordFacts,
} from "./WorkspaceChannelTopicFacts";
import {
  WorkspaceChannelTopicNow,
  WorkspaceChannelTopicProvider,
} from "./WorkspaceChannelTopicProvider";
import { WorkspaceRecord } from "./WorkspaceRecordPeople";
import WorkspaceStoredValue from "./WorkspaceStoredValue";

// What keeping one channel's topic came to.
export enum WorkspaceChannelTopicOutcome {
  // The topic says this already: nothing was sent.
  Unchanged = "Unchanged",
  // The topic was set.
  Set = "Set",
  // Somebody set a topic of their own: it is left as they set it.
  LeftToPeople = "LeftToPeople",
  // The channel is archived or gone.
  NoChannel = "NoChannel",
  // The workspace refused or could not be asked (logged).
  Failed = "Failed",
}

/*
 * A RECORD'S OWN CHANNELS SAY IN THEIR TOPIC WHERE IT STANDS (#13788).
 *
 * Whoever joins an incident's channel partway through sees its header
 * first. Its topic says what they need before they read back - severity,
 * state, Incident Commander and title (WorkspaceChannelTopicText, read by
 * WorkspaceChannelTopicFacts):
 *
 *   Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike
 *
 * for the channels a rule creates for an incident, an alert, an episode or
 * a maintenance event, in Slack (the channel's topic), Mattermost (its
 * header) and Matrix (the room's topic), unless the rule's Keep the channel
 * topic up to date switch is off (WorkspaceChannelTopicSetting).
 *
 * WHEN. A new channel is given its topic as it is created, before anybody
 * is invited (setOnNewChannels), so it is there for the first person in.
 * After that it changes with what it says: the record's state, severity,
 * title or Incident Commander (refreshInBackground, from where each of
 * them changes). Each change of a topic is a line in the channel ("set the
 * channel topic: ..."), so:
 *
 *   - a topic is changed only when what it says changes, and never to say
 *     nothing;
 *   - a change waits a moment (SETTLE_TIME_IN_MS) for the changes that come
 *     with it - acknowledging an incident often makes its Incident
 *     Commander too - and they are said in one change;
 *   - one record's channels are changed one change at a time, across
 *     servers (WorkspaceLiveMessages.withLock), and a server changes a few
 *     records' topics at a time (MAX_REFRESHES_AT_ONCE), so a bulk change of
 *     many records is spread out, not sent at once; a workspace that says
 *     it is busy is asked again when it says to (its Retry-After);
 *   - a channel its rule archives when the record is over is not told the
 *     record is over: it is archived.
 *
 * PEOPLE'S OWN TOPICS. A topic somebody sets in the channel - a bridge
 * link, a word on what the team is doing - is theirs: OneUptime leaves it
 * as they set it, and says nothing in the topic until it is cleared. A
 * topic is OneUptime's while it is empty, or Slack says OneUptime's app set
 * it, or it still says what OneUptime last set: a row of
 * WorkspaceLiveMessage per channel remembers that (ChannelTopic).
 *
 * Never throws, and never holds up what called it: a topic that cannot be
 * set is logged, and the channel, its messages and the change go on as
 * they would have. Nothing is changed for a project a master admin blocked
 * (BlockedProjectNotifications): a topic change shows in the channel, as
 * the bot.
 */
export default class WorkspaceChannelTopic {
  /*
   * How long a change waits before the topic is changed, for the changes
   * that come with it. A change is said as the record is once it has run.
   */
  public static readonly SETTLE_TIME_IN_MS: number = 5_000;

  // How many records' topics one server changes at once.
  public static readonly MAX_REFRESHES_AT_ONCE: number = 4;

  // The records waiting out SETTLE_TIME_IN_MS in this process, by topic key.
  private static waiting: Map<string, ReturnType<typeof setTimeout>> = new Map<
    string,
    ReturnType<typeof setTimeout>
  >();

  // The refreshes running in this process, and those waiting their turn.
  private static running: number = 0;
  private static queued: Array<() => void> = [];

  // The workspace's way to read and set a channel's topic, where it has one.
  public static getProvider(
    workspaceType: WorkspaceType | undefined,
  ): WorkspaceChannelTopicProvider | null {
    if (!WorkspaceChannelTopicSetting.isWorkspaceWithTopic(workspaceType)) {
      return null;
    }

    switch (workspaceType) {
      case WorkspaceType.Slack:
        return SlackChannelTopic.getProvider();
      case WorkspaceType.Mattermost:
        return MattermostChannelHeader.getProvider();
      case WorkspaceType.Matrix:
        return MatrixRoomTopic.getProvider();
      default:
        return null;
    }
  }

  public static getKey(record: WorkspaceChannelTopicRecord): string {
    return WorkspaceLiveMessageKey.forChannelTopic(
      record.recordType,
      record.recordId,
    );
  }

  /*
   * Changes the topics of the record's channels to say where it stands,
   * SETTLE_TIME_IN_MS from now, once for every change made meanwhile. Not
   * waited on, and never throws.
   */
  public static refreshInBackground(record: WorkspaceChannelTopicRecord): void {
    if (!PostgresAppInstance?.isConnected?.()) {
      return;
    }

    const key: string = WorkspaceChannelTopic.getKey(record);

    // Already waiting: it reads the record as it is when it runs.
    if (WorkspaceChannelTopic.waiting.has(key)) {
      return;
    }

    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      WorkspaceChannelTopic.waiting.delete(key);

      WorkspaceChannelTopic.runInTurn(() => {
        return WorkspaceChannelTopic.refresh(record);
      }).catch((error: unknown) => {
        WorkspaceChannelTopic.logRefreshFailure({
          record: record,
          error: error,
        });
      });
    }, WorkspaceChannelTopic.SETTLE_TIME_IN_MS);

    // A server that stops does not wait for a topic.
    timer.unref?.();

    WorkspaceChannelTopic.waiting.set(key, timer);
  }

  /*
   * Whether an update wrote what a record's channel topic says, besides its
   * state - which changes on the record's timeline, and is refreshed from
   * there: its title, or its severity (`severityKeys`, the column and the
   * relation).
   */
  public static isTopicInputWritten(data: {
    written: Record<string, unknown> | undefined;
    severityKeys: ReadonlyArray<string>;
  }): boolean {
    const written: Record<string, unknown> = data.written || {};

    return ["title", ...data.severityKeys].some((key: string): boolean => {
      return Object.prototype.hasOwnProperty.call(written, key);
    });
  }

  /*
   * refreshInBackground for each record an update wrote, when it wrote what
   * their topic says (isTopicInputWritten). Never throws.
   */
  public static refreshAfterUpdate(data: {
    recordType: WorkspaceLiveMessageAnnouncementRecordType;
    recordIds: Array<ObjectID>;
    written: Record<string, unknown> | undefined;
    severityKeys: ReadonlyArray<string>;
  }): void {
    try {
      if (
        !WorkspaceChannelTopic.isTopicInputWritten({
          written: data.written,
          severityKeys: data.severityKeys,
        })
      ) {
        return;
      }

      for (const recordId of data.recordIds) {
        WorkspaceChannelTopic.refreshInBackground({
          recordType: data.recordType,
          recordId: recordId,
        });
      }
    } catch (error) {
      logger.error(
        `WorkspaceChannelTopic: could not plan the update of channel topics after a ${data.recordType} was edited: ${WorkspaceBase.getSendErrorMessage(error)}`,
      );
    }
  }

  /*
   * Changes the topics of the record's channels to say where it stands,
   * now: each channel whose topic is OneUptime's and says something else.
   * Never throws.
   */
  @CaptureSpan()
  public static async refresh(
    record: WorkspaceChannelTopicRecord,
  ): Promise<void> {
    const key: string = WorkspaceChannelTopic.getKey(record);

    try {
      await WorkspaceLiveMessages.withLock(key, async (): Promise<void> => {
        const recordFacts: WorkspaceChannelTopicRecordFacts | null =
          await WorkspaceChannelTopicFacts.read(record);

        if (!recordFacts || recordFacts.channels.length === 0) {
          return;
        }

        if (
          await BlockedProjectNotifications.isBlocked(recordFacts.projectId)
        ) {
          return;
        }

        const kept: Array<WorkspaceLiveMessage> =
          await WorkspaceLiveMessageService.findByMessageKey({
            projectId: recordFacts.projectId,
            messageKey: key,
          });

        for (const workspaceType of WorkspaceChannelTopic.getWorkspaceTypes(
          recordFacts.channels,
        )) {
          await WorkspaceChannelTopic.refreshInWorkspace({
            projectId: recordFacts.projectId,
            key: key,
            workspaceType: workspaceType,
            recordFacts: recordFacts,
            kept: kept,
          });
        }
      });
    } catch (error) {
      WorkspaceChannelTopic.logRefreshFailure({ record: record, error: error });
    }
  }

  /*
   * Gives channels just created for a record their topic, before anybody is
   * invited to them: those its rules keep a topic in. The channels are new,
   * so no topic of anybody's is there to leave alone - unless a refresh got
   * there first, and set this very topic already. Never throws: a channel
   * is set up the same without its topic.
   */
  @CaptureSpan()
  public static async setOnNewChannels(data: {
    projectId: ObjectID;
    notificationFor: WorkspaceRecord;
    workspaceType: WorkspaceType;
    projectAuth: WorkspaceProjectAuthToken;
    channels: Array<NotificationRuleWorkspaceChannel>;
    // The rules the channels were created for.
    rules: Array<WorkspaceNotificationRule>;
  }): Promise<void> {
    try {
      const record: WorkspaceChannelTopicRecord | null =
        WorkspaceChannelTopicFacts.fromWorkspaceRecord(data.notificationFor);
      const provider: WorkspaceChannelTopicProvider | null =
        WorkspaceChannelTopic.getProvider(data.workspaceType);
      const authToken: string | undefined = data.projectAuth?.authToken;

      if (!record || !provider || !authToken || data.channels.length === 0) {
        return;
      }

      const rulesById: Map<
        string,
        Partial<CreateChannelNotificationRule>
      > = WorkspaceChannelTopic.getRulesById(data.rules);

      const channels: Array<NotificationRuleWorkspaceChannel> =
        data.channels.filter(
          (channel: NotificationRuleWorkspaceChannel): boolean => {
            return (
              channel.workspaceType === data.workspaceType &&
              WorkspaceChannelTopicSetting.isKeptForChannel({
                channelRuleIds: WorkspaceChannelTopic.getRuleIds(channel),
                rulesById: rulesById,
              })
            );
          },
        );

      if (channels.length === 0) {
        return;
      }

      const key: string = WorkspaceChannelTopic.getKey(record);

      await WorkspaceLiveMessages.withLock(key, async (): Promise<void> => {
        const recordFacts: WorkspaceChannelTopicRecordFacts | null =
          await WorkspaceChannelTopicFacts.read(record);

        if (!recordFacts) {
          return;
        }

        // A topic change shows in the channel, as the bot: nothing is sent for a blocked project.
        if (await BlockedProjectNotifications.isBlocked(data.projectId)) {
          return;
        }

        const topic: string = WorkspaceChannelTopicText.getTopic({
          facts: recordFacts.facts,
          format: provider.format,
        });

        if (!topic) {
          return;
        }

        const kept: Array<WorkspaceLiveMessage> =
          await WorkspaceLiveMessageService.findByMessageKey({
            projectId: data.projectId,
            messageKey: key,
          });

        for (const channel of channels) {
          const row: WorkspaceLiveMessage | undefined = kept.find(
            (row: WorkspaceLiveMessage): boolean => {
              return (
                row.workspaceType === data.workspaceType &&
                row.channelId === channel.id
              );
            },
          );

          // A refresh that got there first set this very topic.
          if (
            row?.messageData?.topic !== undefined &&
            provider.normalize(row.messageData.topic) ===
              provider.normalize(topic)
          ) {
            continue;
          }

          try {
            await provider.write({
              authToken: authToken,
              channelId: channel.id,
              topic: topic,
            });

            await WorkspaceChannelTopic.remember({
              projectId: data.projectId,
              key: key,
              workspaceType: data.workspaceType,
              channel: channel,
              topic: topic,
              row: row,
            });
          } catch (error) {
            WorkspaceChannelTopic.logFailure({
              projectId: data.projectId,
              channel: channel,
              error: error,
            });
          }
        }
      });
    } catch (error) {
      logger.error(
        `WorkspaceChannelTopic: could not give the new ${data.workspaceType} channels of a record their topic: ${WorkspaceBase.getSendErrorMessage(error)}`,
        { projectId: data.projectId?.toString() } as LogAttributes,
      );
    }
  }

  /*
   * Keeps one channel's topic: sets it to `topic` while the topic is
   * OneUptime's - empty, set by OneUptime's app as the workspace says, or
   * still what OneUptime last set (`row`) - and says something else. A topic
   * OneUptime set already is not asked about again: nothing it says has
   * changed.
   */
  @CaptureSpan()
  public static async keepTopic(data: {
    projectId: ObjectID;
    key: string;
    workspaceType: WorkspaceType;
    provider: WorkspaceChannelTopicProvider;
    projectAuth: WorkspaceProjectAuthToken;
    channel: NotificationRuleWorkspaceChannel;
    topic: string;
    row: WorkspaceLiveMessage | undefined;
  }): Promise<WorkspaceChannelTopicOutcome> {
    const provider: WorkspaceChannelTopicProvider = data.provider;
    const lastSet: string | undefined = data.row?.messageData?.topic;
    const wanted: string = provider.normalize(data.topic);

    if (lastSet !== undefined && provider.normalize(lastSet) === wanted) {
      return WorkspaceChannelTopicOutcome.Unchanged;
    }

    try {
      const now: WorkspaceChannelTopicNow | null = await provider.read({
        authToken: data.projectAuth.authToken!,
        channelId: data.channel.id,
        botUserId: WorkspaceChannelTopic.getBotUserId(data.projectAuth),
      });

      if (!now) {
        return WorkspaceChannelTopicOutcome.NoChannel;
      }

      const current: string = provider.normalize(now.topic);

      if (
        !WorkspaceChannelTopic.isOneUptimes({
          current: current,
          wanted: wanted,
          isSetByOneUptime: now.isSetByOneUptime,
          lastSet:
            lastSet !== undefined ? provider.normalize(lastSet) : undefined,
        })
      ) {
        logger.debug(
          `WorkspaceChannelTopic: the topic of ${data.workspaceType} channel ${data.channel.id} was set by somebody in the channel, so it is left as they set it.`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        return WorkspaceChannelTopicOutcome.LeftToPeople;
      }

      if (current !== wanted) {
        await provider.write({
          authToken: data.projectAuth.authToken!,
          channelId: data.channel.id,
          topic: data.topic,
        });
      }

      await WorkspaceChannelTopic.remember({
        projectId: data.projectId,
        key: data.key,
        workspaceType: data.workspaceType,
        channel: data.channel,
        topic: data.topic,
        row: data.row,
      });

      return current !== wanted
        ? WorkspaceChannelTopicOutcome.Set
        : WorkspaceChannelTopicOutcome.Unchanged;
    } catch (error) {
      WorkspaceChannelTopic.logFailure({
        projectId: data.projectId,
        channel: data.channel,
        error: error,
      });
      return WorkspaceChannelTopicOutcome.Failed;
    }
  }

  /*
   * Whether a channel's topic is OneUptime's to change: it is empty -
   * nobody's, or cleared for OneUptime to fill again - or says what
   * OneUptime would say, or the workspace says OneUptime's app set it, or
   * (where the workspace does not say who did) it is what OneUptime last
   * set. Anything else somebody in the channel set. All of them as the
   * workspace's provider reads them (normalize).
   */
  public static isOneUptimes(data: {
    current: string;
    wanted: string;
    isSetByOneUptime: boolean | undefined;
    lastSet: string | undefined;
  }): boolean {
    if (!data.current || data.current === data.wanted) {
      return true;
    }

    if (data.isSetByOneUptime !== undefined) {
      return data.isSetByOneUptime;
    }

    return data.lastSet !== undefined && data.current === data.lastSet;
  }

  // The workspaces the channels are in that keep a topic, each once.
  private static getWorkspaceTypes(
    channels: Array<NotificationRuleWorkspaceChannel>,
  ): Array<WorkspaceType> {
    const workspaceTypes: Array<WorkspaceType> = [];

    for (const channel of channels) {
      if (
        WorkspaceChannelTopicSetting.isWorkspaceWithTopic(
          channel.workspaceType,
        ) &&
        !workspaceTypes.includes(channel.workspaceType)
      ) {
        workspaceTypes.push(channel.workspaceType);
      }
    }

    return workspaceTypes;
  }

  // One workspace's channels of the record, each kept as its rules say.
  private static async refreshInWorkspace(data: {
    projectId: ObjectID;
    key: string;
    workspaceType: WorkspaceType;
    recordFacts: WorkspaceChannelTopicRecordFacts;
    kept: Array<WorkspaceLiveMessage>;
  }): Promise<void> {
    const provider: WorkspaceChannelTopicProvider | null =
      WorkspaceChannelTopic.getProvider(data.workspaceType);

    if (!provider) {
      return;
    }

    const topic: string = WorkspaceChannelTopicText.getTopic({
      facts: data.recordFacts.facts,
      format: provider.format,
    });

    if (!topic) {
      return;
    }

    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: data.workspaceType,
      });

    if (!projectAuth?.authToken) {
      return;
    }

    const rulesById: Map<
      string,
      Partial<CreateChannelNotificationRule>
    > = WorkspaceChannelTopic.getRulesById(
      await WorkspaceChannelTopic.readRules({
        projectId: data.projectId,
        workspaceType: data.workspaceType,
        eventType: data.recordFacts.eventType,
      }),
    );

    for (const channel of data.recordFacts.channels) {
      if (channel.workspaceType !== data.workspaceType) {
        continue;
      }

      const ruleIds: Array<string> = WorkspaceChannelTopic.getRuleIds(channel);

      if (
        !WorkspaceChannelTopicSetting.isKeptForChannel({
          channelRuleIds: ruleIds,
          rulesById: rulesById,
        })
      ) {
        continue;
      }

      // Archived as the record is over: nothing to tell it first.
      if (
        !data.recordFacts.isOngoing &&
        WorkspaceChannelTopic.isArchivedWhenOver({
          channelRuleIds: ruleIds,
          rulesById: rulesById,
        })
      ) {
        continue;
      }

      await WorkspaceChannelTopic.keepTopic({
        projectId: data.projectId,
        key: data.key,
        workspaceType: data.workspaceType,
        provider: provider,
        projectAuth: projectAuth,
        channel: channel,
        topic: topic,
        row: data.kept.find((row: WorkspaceLiveMessage): boolean => {
          return (
            row.workspaceType === data.workspaceType &&
            row.channelId === channel.id
          );
        }),
      });
    }
  }

  /*
   * Whether one of the channel's rules archives it when the record is over
   * (archiveWorkspaceChannels archives a channel when any of its rules
   * says so).
   */
  private static isArchivedWhenOver(data: {
    channelRuleIds: Array<string>;
    rulesById: Map<string, Partial<CreateChannelNotificationRule>>;
  }): boolean {
    return data.channelRuleIds.some((ruleId: string): boolean => {
      return Boolean(
        data.rulesById.get(ruleId.toLowerCase())?.archiveChannelAutomatically,
      );
    });
  }

  // The project's rules for this kind of record in one workspace.
  private static async readRules(data: {
    projectId: ObjectID;
    workspaceType: WorkspaceType;
    eventType: NotificationRuleEventType;
  }): Promise<Array<WorkspaceNotificationRule>> {
    return await WorkspaceNotificationRuleService.findBy({
      query: {
        projectId: data.projectId,
        workspaceType: data.workspaceType,
        eventType: data.eventType,
      },
      select: {
        _id: true,
        notificationRule: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });
  }

  // The rules by lower-cased id, as their channels name them.
  private static getRulesById(
    rules: Array<WorkspaceNotificationRule>,
  ): Map<string, Partial<CreateChannelNotificationRule>> {
    const rulesById: Map<
      string,
      Partial<CreateChannelNotificationRule>
    > = new Map<string, Partial<CreateChannelNotificationRule>>();

    for (const rule of rules) {
      if (rule.id) {
        rulesById.set(
          rule.id.toString().toLowerCase(),
          (rule.notificationRule ||
            {}) as Partial<CreateChannelNotificationRule>,
        );
      }
    }

    return rulesById;
  }

  // Every rule that asked for the channel: its first, and those sharing it.
  private static getRuleIds(
    channel: NotificationRuleWorkspaceChannel,
  ): Array<string> {
    const ruleIds: Array<string> = [];

    for (const ruleId of [
      channel.notificationRuleId,
      ...(Array.isArray(channel.notificationRuleIds)
        ? channel.notificationRuleIds
        : []),
    ]) {
      if (typeof ruleId === "string" && ruleId && !ruleIds.includes(ruleId)) {
        ruleIds.push(ruleId);
      }
    }

    return ruleIds;
  }

  private static getBotUserId(
    projectAuth: WorkspaceProjectAuthToken,
  ): string | undefined {
    const botUserId: unknown = (
      projectAuth.miscData as { botUserId?: unknown } | undefined
    )?.botUserId;

    return typeof botUserId === "string" && botUserId ? botUserId : undefined;
  }

  // Remembers the topic OneUptime gave the channel.
  private static async remember(data: {
    projectId: ObjectID;
    key: string;
    workspaceType: WorkspaceType;
    channel: NotificationRuleWorkspaceChannel;
    topic: string;
    row: WorkspaceLiveMessage | undefined;
  }): Promise<void> {
    const contentHash: string = crypto
      .createHash("sha256")
      .update(data.topic)
      .digest("hex");

    if (data.row?.id) {
      await WorkspaceLiveMessageService.updateOneById({
        id: data.row.id,
        data: {
          contentHash: contentHash,
          messageData: { ...(data.row.messageData || {}), topic: data.topic },
        },
        props: { isRoot: true },
      });
      return;
    }

    if (
      !WorkspaceLiveMessages.canKeepPlace({
        projectId: data.projectId,
        channelId: data.channel.id,
        teamId: data.channel.teamId,
      })
    ) {
      return;
    }

    const row: WorkspaceLiveMessage = new WorkspaceLiveMessage();
    row.projectId = data.projectId;
    row.workspaceType = data.workspaceType;
    row.messageKey = data.key;
    row.destinationType = WorkspaceLiveMessageDestinationType.Channel;
    row.channelId = data.channel.id;
    row.channelName = WorkspaceStoredValue.channelName(data.channel.name) || "";

    if (data.channel.teamId) {
      row.teamId = data.channel.teamId;
    }

    // A channel's topic, not a message: there is no message id.
    row.messageId = "";
    row.contentHash = contentHash;
    row.messageData = { topic: data.topic };

    await WorkspaceLiveMessageService.create({
      data: row,
      props: { isRoot: true },
    });
  }

  private static logRefreshFailure(data: {
    record: WorkspaceChannelTopicRecord;
    error: unknown;
  }): void {
    logger.error(
      `WorkspaceChannelTopic: could not update the channel topics of ${data.record.recordType} ${data.record.recordId.toString()}: ${WorkspaceBase.getSendErrorMessage(data.error)}`,
    );
  }

  private static logFailure(data: {
    projectId: ObjectID;
    channel: NotificationRuleWorkspaceChannel;
    error: unknown;
  }): void {
    logger.warn(
      `WorkspaceChannelTopic: could not set the topic of ${data.channel.workspaceType} channel ${data.channel.id}: ${WorkspaceBase.getSendErrorMessage(data.error)}`,
      { projectId: data.projectId.toString() } as LogAttributes,
    );
  }

  /*
   * Runs `work` once fewer than MAX_REFRESHES_AT_ONCE others are running,
   * in the order they came. A refresh that ends hands its turn to the next
   * one waiting, so none starts out of turn.
   */
  public static async runInTurn<T>(work: () => Promise<T>): Promise<T> {
    if (
      WorkspaceChannelTopic.running >=
      WorkspaceChannelTopic.MAX_REFRESHES_AT_ONCE
    ) {
      await new Promise<void>((resolve: () => void) => {
        WorkspaceChannelTopic.queued.push(resolve);
      });
    } else {
      WorkspaceChannelTopic.running++;
    }

    try {
      return await work();
    } finally {
      const next: (() => void) | undefined =
        WorkspaceChannelTopic.queued.shift();

      if (next) {
        next();
      } else {
        WorkspaceChannelTopic.running--;
      }
    }
  }
}
