import RunCron from "../../Utils/Cron";
import {
  INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
  INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
  runWithInstanceHealthLease,
} from "../InstanceHealth/InstanceHealthLock";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import User from "Common/Models/DatabaseModels/User";
import UserPush from "Common/Models/DatabaseModels/UserPush";
import { Host, IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueLiveness, {
  QueueLivenessAnswer,
} from "Common/Server/Infrastructure/QueueLiveness";
import Redis from "Common/Server/Infrastructure/Redis";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import MailService from "Common/Server/Services/MailService";
import PushNotificationService from "Common/Server/Services/PushNotificationService";
import SmsService from "Common/Server/Services/SmsService";
import UserPushService from "Common/Server/Services/UserPushService";
import UserService from "Common/Server/Services/UserService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import {
  readClickhouseDisks,
  readClickhouseDiskSettings,
} from "Common/Server/Utils/InstanceHealth/InstanceCapacity";
import {
  getQueueRedisInfoSnapshot,
  getRedisInfoSnapshot,
  RedisInfoSnapshot,
} from "Common/Server/Utils/InstanceHealth/RedisHealth";
import OwnCheckRuns, {
  OwnCheck,
} from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import PushNotificationUtil from "Common/Server/Utils/PushNotificationUtil";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import GlobalProbesDisconnectedReader from "Common/Server/Utils/Probe/GlobalProbesDisconnectedReader";
import ProbeAlarmLog, {
  ProbeAlarm,
} from "Common/Server/Utils/Probe/ProbeAlarmLog";
import ProbeSchedulingFleetMetrics from "Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import GlobalRunnerHeartbeatsReader from "Common/Server/Utils/Runner/GlobalRunnerHeartbeatsReader";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import CustomChannelHealthReader from "Common/Server/Utils/Notification/CustomChannelHealthReader";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";
import EmptyResponseData from "Common/Types/API/EmptyResponse";
import { ServerAlertCustomChannelsSignal } from "Common/Types/CustomNotificationChannel/CustomChannelAlerts";
import { CustomChannelHealthFact } from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import PartialEntity from "Common/Types/Database/PartialEntity";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { InstallationHealthProbeBehind } from "Common/Types/InstallationHealth/InstallationHealth";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import { GlobalProbesDisconnected } from "Common/Types/Probe/GlobalProbesDisconnected";
import GlobalRunnerHeartbeatsUtil, {
  GlobalRunnersOutage,
} from "Common/Types/Runner/GlobalRunnerHeartbeats";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import PushDeviceType from "Common/Types/PushNotification/PushDeviceType";
import PushNotificationMessage from "Common/Types/PushNotification/PushNotificationMessage";
import {
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityClickhouseDiskSettings,
} from "Common/Types/InstanceCapacity/InstanceCapacity";
import ServerAlertsUtil, {
  ServerAlertBackgroundWorkSignal,
  ServerAlertChannel,
  ServerAlertClickhouseBackpressureSignal,
  ServerAlertClickhouseDiskSignal,
  ServerAlertClusterSignals,
  ServerAlertMessage,
  ServerAlertPlan,
  ServerAlertPostgresConnectionsSignal,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
  ServerAlertValkeySignal,
  getServerAlertSettings,
} from "Common/Types/ServerSending/ServerAlerts";
import { ServerSendingStatusAnswer } from "Common/Types/ServerSending/ServerSendingStatus";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";

/*
 * TELLING MASTER ADMINS WHEN THE SERVER'S EMAIL OR GLOBAL PROBES STOP
 * WORKING, A GLOBAL PROBE FALLS BEHIND, OR APP REPLICAS STOP HANDING THE
 * PROBES THEIR WORK, AND WHEN IT IS RIGHT AGAIN (#6879, #9500, #11323).
 *
 * Every five minutes, under the instance-health lease so two replicas never
 * tell twice: where the server stands (ServerSendingStatus) against what was
 * last told (GlobalConfig.serverAlertState), by the rules in
 * Types/ServerSending/ServerAlerts - only a change, at most one message
 * about a thing an hour, never through the channel it is about, never to
 * anyone but the master admins. Each message goes through every channel
 * master admins chose that the server can send through now: a push to each
 * master admin's own devices, an SMS to the number they gave, and - for
 * the probes - the Admin Notification Email. A channel that refuses is
 * logged and the others go on; nothing is thrown. The state is written
 * only when it changes.
 *
 * Which global probes are behind - their monitors checked, or their
 * network devices polled, later than their interval - is read as OneUptime
 * Health reads it (GlobalProbesBehind). A read that fails says nothing of
 * them this time, and changes nothing.
 *
 * Which App replicas refuse the probes their work - answer most probe
 * requests for it busy, for minutes - is read from the view every replica
 * writes to Valkey (ProbeSchedulingFleetMetrics.readWorkRefusals): the
 * episode of each replica's refusal alarm (#11321). With Valkey unreadable
 * nothing is said of them this time.
 *
 * How the custom notification channels' pages go (#12943) is read as
 * OneUptime Health reads it (CustomChannelHealthReader): a channel that is
 * on and failing is told, and all of them delivering again.
 *
 * Which global probes stopped reporting while another still reports
 * (#12953) is read as OneUptime Health reads it
 * (GlobalProbesDisconnectedReader): each one is named once, and all of
 * them reporting again is told too.
 *
 * While one has been behind for minutes, every run also raises an alarm in
 * the server log (GlobalProbesBehind.getAlarmText, ProbeAlarmLog): an error
 * line, one a run, that says whether master admins are told and how. On 27
 * November 2026 OneUptime Cloud's global probes were behind for twelve
 * hours, and the notifications, which OneUptime Cloud sends only once its
 * operator chose where, went nowhere and said nothing.
 *
 * Whether a server takes the jobs of paging, notifications and the
 * scheduled jobs, on time (#12784), is read as OneUptime Health reads it
 * (QueueLiveness). This job is one of those jobs, so when none does it
 * does not run: a timer every server with the workers' jobs keeps runs the
 * same look then (ServerAlertsStandby).
 */

export const SERVER_ALERTS_JOB_NAME: string = "ServerAlerts:TellMasterAdmins";

// How each alert channel is sent through; the job's tests stand in for them.
export interface ServerAlertSenders {
  // Whether any of the master admins' devices took it.
  push: (data: {
    title: string;
    body: string;
    tag: string;
  }) => Promise<boolean>;
  sms: (data: { to: Phone; text: string }) => Promise<boolean>;
  email: (data: { to: Email; title: string; body: string }) => Promise<boolean>;
}

const isAccepted: (
  response: HTTPResponse<EmptyResponseData> | HTTPErrorResponse,
) => boolean = (
  response: HTTPResponse<EmptyResponseData> | HTTPErrorResponse,
): boolean => {
  return !(response instanceof HTTPErrorResponse) && !response.isFailure();
};

// The verified push devices of every master admin, each token once.
const readMasterAdminDevices: () => Promise<
  Map<PushDeviceType, Array<{ token: string; name: string }>>
> = async (): Promise<
  Map<PushDeviceType, Array<{ token: string; name: string }>>
> => {
  const masterAdmins: Array<User> = await UserService.findBy({
    query: { isMasterAdmin: true },
    select: { _id: true },
    limit: LIMIT_MAX,
    skip: 0,
    props: { isRoot: true },
  });

  const byType: Map<
    PushDeviceType,
    Array<{ token: string; name: string }>
  > = new Map();

  if (masterAdmins.length === 0) {
    return byType;
  }

  const rows: Array<UserPush> = await UserPushService.findBy({
    query: {
      userId: QueryHelper.any(
        masterAdmins
          .map((user: User): ObjectID | undefined => {
            return user.id || undefined;
          })
          .filter((id: ObjectID | undefined): boolean => {
            return Boolean(id);
          }) as Array<ObjectID>,
      ),
      isVerified: true,
    },
    select: { deviceToken: true, deviceType: true, deviceName: true },
    limit: LIMIT_MAX,
    skip: 0,
    props: { isRoot: true },
  });

  const seen: Set<string> = new Set<string>();

  for (const row of rows) {
    const token: string = (row.deviceToken || "").trim();

    if (!token || seen.has(token)) {
      continue;
    }

    seen.add(token);

    const type: PushDeviceType = row.deviceType || PushDeviceType.Web;
    const devices: Array<{ token: string; name: string }> =
      byType.get(type) || [];

    devices.push({ token, name: (row.deviceName || "").trim() || "Device" });
    byType.set(type, devices);
  }

  return byType;
};

export const SERVER_ALERT_SENDERS: ServerAlertSenders = {
  push: async (data: {
    title: string;
    body: string;
    tag: string;
  }): Promise<boolean> => {
    const byType: Map<
      PushDeviceType,
      Array<{ token: string; name: string }>
    > = await readMasterAdminDevices();

    const message: PushNotificationMessage =
      PushNotificationUtil.createGenericNotification({
        title: data.title,
        body: data.body,
        clickAction: "/admin",
        tag: data.tag,
        requireInteraction: false,
      });

    const results: Array<PromiseSettledResult<void>> = await Promise.allSettled(
      Array.from(byType.entries()).map(
        ([deviceType, devices]: [
          PushDeviceType,
          Array<{ token: string; name: string }>,
        ]): Promise<void> => {
          return PushNotificationService.sendPushNotification(
            { devices, message, deviceType },
            { isSensitive: false },
          );
        },
      ),
    );

    return results.some((result: PromiseSettledResult<void>): boolean => {
      return result.status === "fulfilled";
    });
  },
  sms: async (data: { to: Phone; text: string }): Promise<boolean> => {
    return isAccepted(
      await SmsService.sendSms(
        { to: data.to, message: data.text },
        {
          /*
           * The server's own Twilio account: a message about the server to
           * its master admins, which no project sends or pays for - so it
           * passes no project's config and names no project.
           */
          customTwilioConfig: undefined,
          isSensitive: false,
          failIfNotSent: true,
        },
      ),
    );
  },
  email: async (data: {
    to: Email;
    title: string;
    body: string;
  }): Promise<boolean> => {
    return isAccepted(
      await MailService.sendMail({
        toEmail: data.to,
        subject: data.title,
        isSubjectLiteral: true,
        templateType: EmailTemplateType.SimpleMessage,
        vars: { subject: data.title, message: data.body },
      }),
    );
  },
};

const sendThrough: (data: {
  channel: ServerAlertChannel;
  message: ServerAlertMessage;
  text: { title: string; body: string };
  settings: ServerAlertSettings;
  senders: ServerAlertSenders;
}) => Promise<boolean> = async (data: {
  channel: ServerAlertChannel;
  message: ServerAlertMessage;
  text: { title: string; body: string };
  settings: ServerAlertSettings;
  senders: ServerAlertSenders;
}): Promise<boolean> => {
  switch (data.channel) {
    case ServerAlertChannel.Push:
      return await data.senders.push({
        title: data.text.title,
        body: data.text.body,
        tag: `server-alert-${data.message.subject}`,
      });
    case ServerAlertChannel.SMS:
      return data.settings.smsNumber
        ? await data.senders.sms({
            to: new Phone(data.settings.smsNumber),
            text: data.text.body,
          })
        : false;
    case ServerAlertChannel.Email:
      return data.settings.adminNotificationEmail
        ? await data.senders.email({
            to: new Email(data.settings.adminNotificationEmail),
            title: data.text.title,
            body: data.text.body,
          })
        : false;
  }

  return false;
};

// The global probes behind, or null when they could not be read.
const readGlobalProbesBehind: () => Promise<Array<InstallationHealthProbeBehind> | null> =
  async (): Promise<Array<InstallationHealthProbeBehind> | null> => {
    try {
      return await GlobalProbesBehind.read();
    } catch (err) {
      logger.warn(
        "Could not read which global probes are behind; master admins are told nothing of them this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * The alarm in the server log while a global probe has been behind for
 * minutes, whatever master admins are told (see the top of this file).
 * Never throws: the alarm must not keep master admins from being told.
 */
const raiseGlobalProbesBehindAlarm: (data: {
  behind: Array<InstallationHealthProbeBehind> | null;
  answer: ServerSendingStatusAnswer;
  settings: ServerAlertSettings;
  now: Date;
}) => void = (data: {
  behind: Array<InstallationHealthProbeBehind> | null;
  answer: ServerSendingStatusAnswer;
  settings: ServerAlertSettings;
  now: Date;
}): void => {
  if (!data.behind || data.behind.length === 0) {
    return;
  }

  try {
    const text: string | null = GlobalProbesBehind.getAlarmText({
      behind: data.behind,
      now: data.now,
      channels: ServerAlertsUtil.getChannels(
        ServerAlertSubject.GlobalProbesBehind,
        data.answer,
        data.settings,
      ),
    });

    if (text) {
      ProbeAlarmLog.raise(ProbeAlarm.GlobalProbesBehind, text);
    }
  } catch (err) {
    logger.error(err);
  }
};

// The queues of paging, notifications and the scheduled jobs (#12784).
const BACKGROUND_WORK_QUEUES: Array<QueueName> = [
  QueueName.WorkerCritical,
  QueueName.WorkerNotifications,
  QueueName.Worker,
];

/*
 * Whether a server takes their jobs, on time; null when Valkey could not
 * be read, so an outage of it never looks like work that stopped.
 */
const readBackgroundWork: () => Promise<ServerAlertBackgroundWorkSignal | null> =
  async (): Promise<ServerAlertBackgroundWorkSignal | null> => {
    try {
      if (!Redis.isConnected() || !Redis.getClient()) {
        return null;
      }

      const queues: Array<QueueLivenessAnswer> = await QueueLiveness.read({
        queueNames: BACKGROUND_WORK_QUEUES,
      });

      return ServerAlertsUtil.evaluateBackgroundWork(
        queues.map((queue: QueueLivenessAnswer) => {
          return {
            name: queue.queueName,
            waiting: 0,
            workers: queue.workers,
            overdue: queue.overdue,
          };
        }),
      );
    } catch (err) {
      logger.warn(
        "Could not read who works the queues; master admins are told nothing of background work this time.",
      );
      logger.warn(err);
      return null;
    }
  };

// Valkey / Queue Valkey pressure, or null when Valkey could not be read.
const readValkeyPressure: () => Promise<ServerAlertValkeySignal | null> =
  async (): Promise<ServerAlertValkeySignal | null> => {
    try {
      const [primary, queue]: [
        RedisInfoSnapshot | null,
        RedisInfoSnapshot | null,
      ] = await Promise.all([
        getRedisInfoSnapshot(),
        getQueueRedisInfoSnapshot(),
      ]);

      return ServerAlertsUtil.evaluateValkeyPressure({ primary, queue });
    } catch (err) {
      logger.warn(
        "Could not read Valkey health; master admins are told nothing of Valkey pressure this time.",
      );
      logger.warn(err);
      return null;
    }
  };

// PostgreSQL active vs max_connections, or null when Postgres could not be read.
const readPostgresConnections: () => Promise<ServerAlertPostgresConnectionsSignal | null> =
  async (): Promise<ServerAlertPostgresConnectionsSignal | null> => {
    try {
      if (!PostgresAppInstance.isConnected()) {
        return null;
      }

      const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
        PostgresAppInstance.getDataSource();

      if (!dataSource || !dataSource.isInitialized) {
        return null;
      }

      const rows: Array<{
        active_connections?: string | number | null;
        max_connections?: string | number | null;
      }> = await dataSource.query(`
        SELECT
          (SELECT count(*)::int FROM pg_stat_activity) AS active_connections,
          current_setting('max_connections')::int AS max_connections
      `);

      const row:
        | {
            active_connections?: string | number | null;
            max_connections?: string | number | null;
          }
        | undefined = rows[0];

      if (!row) {
        return null;
      }

      const activeConnections: number = Number(row.active_connections);
      const maxConnections: number = Number(row.max_connections);

      if (
        !Number.isFinite(activeConnections) ||
        !Number.isFinite(maxConnections) ||
        maxConnections <= 0
      ) {
        return null;
      }

      return ServerAlertsUtil.evaluatePostgresConnections({
        activeConnections,
        maxConnections,
      });
    } catch (err) {
      logger.warn(
        "Could not read PostgreSQL connection usage; master admins are told nothing of it this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * ClickHouse insert backpressure flag in Valkey, or null when Valkey is
 * disconnected or unreadable (so a Valkey outage never looks like recovery).
 */
const readClickhouseBackpressure: () => Promise<ServerAlertClickhouseBackpressureSignal | null> =
  async (): Promise<ServerAlertClickhouseBackpressureSignal | null> => {
    try {
      if (!Redis.isConnected() || !Redis.getClient()) {
        return null;
      }

      return {
        isFailing: await TelemetryInsertBackpressure.isActive(),
      };
    } catch (err) {
      logger.warn(
        "Could not read ClickHouse insert backpressure; master admins are told nothing of it this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * The custom notification channels that are on, and how their pages go
 * (#12943), or null when custom channels are not active or could not be
 * read: nothing is said of them this time.
 */
const readCustomChannels: () => Promise<ServerAlertCustomChannelsSignal | null> =
  async (): Promise<ServerAlertCustomChannelsSignal | null> => {
    try {
      const channels: Array<CustomChannelHealthFact> | null =
        await CustomChannelHealthReader.readChannelsThatAreOn();

      return channels ? { channels: channels } : null;
    } catch (err) {
      logger.warn(
        "Could not read how the custom channels' pages go; master admins are told nothing of them this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * The global Runners marked offline (#12963), from the marks Workers
 * Runner:UpdateLiveStatus keeps on them (GlobalRunnerHeartbeats.getOutage):
 * a mark holds for minutes, so a look every five never misses a Runner that
 * stopped for six, and none is made in the grace after OneUptime's own
 * downtime. Null - nothing said of them - when PostgreSQL cannot be read,
 * no global Runner ever heartbeated, or no Runner work runs on the server.
 */
export const readGlobalRunnersOutage: () => Promise<GlobalRunnersOutage | null> =
  async (): Promise<GlobalRunnersOutage | null> => {
    try {
      if (!PostgresAppInstance.isConnected()) {
        return null;
      }

      return GlobalRunnerHeartbeatsUtil.getOutage(
        (await GlobalRunnerHeartbeatsReader.read()).runners,
      );
    } catch (err) {
      logger.warn(
        "Could not read the global Runners; master admins are told nothing of them this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * The global probes, those that stopped reporting and those that report
 * (#12953), as OneUptime Health reads them (GlobalProbesDisconnectedReader).
 * Null - nothing said of them - when PostgreSQL cannot be read.
 */
export const readGlobalProbesDisconnected: () => Promise<GlobalProbesDisconnected | null> =
  async (): Promise<GlobalProbesDisconnected | null> => {
    try {
      if (!PostgresAppInstance.isConnected()) {
        return null;
      }

      return await GlobalProbesDisconnectedReader.read();
    } catch (err) {
      logger.warn(
        "Could not read which global probes stopped reporting; master admins are told nothing of them this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * ClickHouse's fullest disk against its critical line (#12783), or null
 * when its disks could not be read or its notification is turned off on
 * the ClickHouse page: a ClickHouse that does not answer never looks like
 * one with room.
 */
const readClickhouseDisk: () => Promise<ServerAlertClickhouseDiskSignal | null> =
  async (): Promise<ServerAlertClickhouseDiskSignal | null> => {
    try {
      const [disks, diskSettings]: [
        Array<InstanceCapacityClickhouseDiskReading> | null,
        InstanceCapacityClickhouseDiskSettings,
      ] = await Promise.all([
        readClickhouseDisks(),
        readClickhouseDiskSettings(),
      ]);

      return ServerAlertsUtil.evaluateClickhouseDisk({
        disks: disks,
        settings: diskSettings,
      });
    } catch (err) {
      logger.warn(
        "Could not read ClickHouse's disks; master admins are told nothing of them this time.",
      );
      logger.warn(err);
      return null;
    }
  };

export const tellMasterAdmins: (options?: {
  now?: Date;
  senders?: ServerAlertSenders;
  clusterSignals?: ServerAlertClusterSignals;
}) => Promise<void> = async (options?: {
  now?: Date;
  senders?: ServerAlertSenders;
  clusterSignals?: ServerAlertClusterSignals;
}): Promise<void> => {
  const now: Date = options?.now || new Date();
  const senders: ServerAlertSenders = options?.senders || SERVER_ALERT_SENDERS;

  const config: GlobalConfig | null = await GlobalConfigService.findOneById({
    id: ObjectID.getZeroObjectID(),
    select: {
      serverAlertPhoneNumber: true,
      isServerAlertPushOn: true,
      serverAlertState: true,
      adminNotificationEmail: true,
    },
    props: { isRoot: true },
  });

  const settings: ServerAlertSettings = getServerAlertSettings({
    smsNumber: config?.serverAlertPhoneNumber?.toString() || null,
    isPushOn: config?.isServerAlertPushOn ?? null,
    adminNotificationEmail: config?.adminNotificationEmail?.toString() || null,
    isBillingEnabled: IsBillingEnabled,
  });

  const answer: ServerSendingStatusAnswer =
    await ServerSendingStatus.getAnswer();

  const globalProbesBehind: Array<InstallationHealthProbeBehind> | null =
    await readGlobalProbesBehind();

  raiseGlobalProbesBehindAlarm({
    behind: globalProbesBehind,
    answer: answer,
    settings: settings,
    now: now,
  });

  const probeWorkRefusals: ProbeWorkRefusals | null =
    await ProbeSchedulingFleetMetrics.readWorkRefusals();

  let clusterSignals: ServerAlertClusterSignals;

  if (options?.clusterSignals !== undefined) {
    clusterSignals = options.clusterSignals;
  } else {
    const [
      backgroundWork,
      valkeyPressure,
      postgresConnections,
      clickhouseBackpressure,
      customChannels,
      clickhouseDisk,
    ]: [
      ServerAlertBackgroundWorkSignal | null,
      ServerAlertValkeySignal | null,
      ServerAlertPostgresConnectionsSignal | null,
      ServerAlertClickhouseBackpressureSignal | null,
      ServerAlertCustomChannelsSignal | null,
      ServerAlertClickhouseDiskSignal | null,
    ] = await Promise.all([
      readBackgroundWork(),
      readValkeyPressure(),
      readPostgresConnections(),
      readClickhouseBackpressure(),
      readCustomChannels(),
      readClickhouseDisk(),
    ]);

    clusterSignals = {
      backgroundWork,
      valkeyPressure,
      postgresConnections,
      clickhouseBackpressure,
      customChannels,
      clickhouseDisk,
    };

    // A global Runner offline (#12963).
    clusterSignals.globalRunners = await readGlobalRunnersOutage();

    // A global probe that stopped while another reports (#12953).
    clusterSignals.globalProbesDisconnected =
      await readGlobalProbesDisconnected();
  }

  const plan: ServerAlertPlan = ServerAlertsUtil.plan({
    answer: answer,
    state: ServerAlertsUtil.readState(config?.serverAlertState),
    settings: settings,
    now: now,
    globalProbesBehind: globalProbesBehind,
    probeWorkRefusals: probeWorkRefusals,
    clusterSignals: clusterSignals,
  });

  let state: ServerAlertState = plan.state;
  let hasStateChanged: boolean = plan.hasStateChanged;

  for (const message of plan.messages) {
    const text: { title: string; body: string } = ServerAlertsUtil.getText({
      message: message,
      serverName: Host || "OneUptime",
      probes: answer.globalProbes,
      globalProbesBehind: globalProbesBehind,
      probeWorkRefusals: probeWorkRefusals,
      clusterSignals: clusterSignals,
      now: now,
    });

    const sentThrough: Array<ServerAlertChannel> = [];

    for (const channel of message.channels) {
      try {
        if (await sendThrough({ channel, message, text, settings, senders })) {
          sentThrough.push(channel);
        }
      } catch (err) {
        logger.warn(
          `Could not tell master admins by ${channel} that ${message.subject} is ${message.condition}.`,
        );
        logger.warn(err);
      }
    }

    /*
     * The only trace that an outage reached nobody, so it is said at every
     * LOG_LEVEL but OFF (#12762): a subject is tried an hour apart at the
     * soonest, so a line an hour at most for each.
     */
    if (sentThrough.length === 0) {
      logger.warn(
        `Master admins could not be told that ${message.subject} is ${message.condition}: no channel took the message. It is tried again within the hour.`,
        OPERATOR_NOTICE,
      );
    }

    state = ServerAlertsUtil.afterSending({
      state: state,
      message: message,
      sentThrough: sentThrough,
      now: now,
    });
    hasStateChanged = true;
  }

  if (!hasStateChanged) {
    return;
  }

  /*
   * Set by name, as GlobalConfigService sets its other JSON columns: a JSON
   * value spelled out in a PartialEntity is a type too deep to check.
   */
  const update: PartialEntity<GlobalConfig> = {};

  (update as Record<string, unknown>)["serverAlertState"] =
    ServerAlertsUtil.toJSON(state);

  await GlobalConfigService.updateOneById({
    id: ObjectID.getZeroObjectID(),
    data: update,
    props: { isRoot: true },
  });
};

/*
 * One look, under the instance-health lease so two servers never tell
 * twice, recorded once it is done (OwnCheckRuns, #12927): OneUptime Health
 * says so when none has been for 15 minutes.
 */
export const runTellMasterAdminsWithLock: () => Promise<void> =
  async (): Promise<void> => {
    await runWithInstanceHealthLease({
      jobName: SERVER_ALERTS_JOB_NAME,
      lockLabel: "server alerts",
      leaseTtlInSeconds: INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
      run: async (): Promise<void> => {
        await tellMasterAdmins();
        await OwnCheckRuns.record(OwnCheck.ServerAlerts);
      },
    });
  };

RunCron(
  SERVER_ALERTS_JOB_NAME,
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES * 60 * 1000,
  },
  async () => {
    await runTellMasterAdminsWithLock();
  },
);
