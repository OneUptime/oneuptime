import RunCron from "../../Utils/Cron";
import {
  INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
  INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
  runWithInstanceHealthLease,
} from "../InstanceHealth/InstanceHealthLock";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import { Host, IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueLiveness, {
  QueueLivenessAnswer,
} from "Common/Server/Infrastructure/QueueLiveness";
import Redis from "Common/Server/Infrastructure/Redis";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import {
  readClickhouseDisks,
  readClickhouseDiskSettings,
} from "Common/Server/Utils/InstanceHealth/InstanceCapacity";
import {
  getQueueRedisInfoSnapshot,
  getRedisInfoSnapshot,
  RedisInfoSnapshot,
} from "Common/Server/Utils/InstanceHealth/RedisHealth";
import {
  addValkeyCounterWindow,
  ValkeyInfoReading,
  ValkeyInstance,
} from "Common/Server/Utils/InstanceHealth/ValkeyCounterHistory";
import {
  PostgresConnectionCounts,
  readPostgresConnectionCounts,
} from "Common/Server/Utils/InstanceHealth/PostgresReadings";
import OwnCheckRuns, {
  OwnCheck,
} from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import GlobalProbesDisconnectedReader from "Common/Server/Utils/Probe/GlobalProbesDisconnectedReader";
import ProbeAlarmLog, {
  ProbeAlarm,
} from "Common/Server/Utils/Probe/ProbeAlarmLog";
import ProbeSchedulingFleetMetrics from "Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import GlobalRunnerHeartbeatsReader from "Common/Server/Utils/Runner/GlobalRunnerHeartbeatsReader";
import BackupsAlertReader, {
  BACKUPS_ALERT_SELECT,
} from "Common/Server/Utils/ServerAlerts/BackupsAlertReader";
import CapacityEmailCoverage from "Common/Server/Utils/ServerAlerts/CapacityEmailCoverage";
import MasterAdminRecipients from "Common/Server/Utils/ServerAlerts/MasterAdminRecipients";
import ServerAlertReachReader from "Common/Server/Utils/ServerAlerts/ServerAlertReachReader";
import ServerAlertSending from "Common/Server/Utils/ServerAlerts/ServerAlertSending";
import ServerAlertDestinationSender from "Common/Server/Utils/ServerAlerts/ServerAlertDestinationSender";
import ServerAlertLinks from "Common/Server/Utils/ServerAlerts/ServerAlertLinks";
import { linkServerAlertSeeWhy } from "Common/Types/ServerSending/ServerAlertSeeWhy";
import ServerSendingStatus, {
  ServerExtendedChannelHealthStatus,
} from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import CustomChannelHealthReader from "Common/Server/Utils/Notification/CustomChannelHealthReader";
import WorkspaceAppHealthStatus from "Common/Server/Utils/Workspace/WorkspaceAppHealthStatus";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";
import { readTelemetryIngestSheddingSettingsFromEnv } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import { ServerAlertCustomChannelsSignal } from "Common/Types/CustomNotificationChannel/CustomChannelAlerts";
import { CustomChannelHealthFact } from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import PartialEntity from "Common/Types/Database/PartialEntity";
import Email from "Common/Types/Email";
import { InstallationHealthProbeBehind } from "Common/Types/InstallationHealth/InstallationHealth";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import { GlobalProbesDisconnected } from "Common/Types/Probe/GlobalProbesDisconnected";
import GlobalRunnerHeartbeatsUtil, {
  GlobalRunnersOutage,
} from "Common/Types/Runner/GlobalRunnerHeartbeats";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import { ServerAlertExtendedChannel } from "Common/Types/ServerSending/ServerChannelAlerts";
import { ServerAlertWorkspaceAppsSignal } from "Common/Types/ServerSending/WorkspaceAppAlerts";
import { ServerAlertBackupsSignal } from "Common/Types/ServerSending/BackupAlerts";
import FindingAlertsUtil, {
  FINDING_ALERTS_STATE_KEY,
  FindingAlertMessage,
} from "Common/Types/ServerSending/FindingAlerts";
import ServerAlertDestinationsUtil, {
  SERVER_ALERT_DESTINATIONS_STATE_KEY,
  ServerAlertDestination,
} from "Common/Types/ServerSending/ServerAlertDestinations";
import { ServerAlertReach } from "Common/Types/ServerSending/ServerAlertReach";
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
import { FindingsTold, tellFindings } from "./TellFindings";
import TellDestinations, {
  ResolvePendingAtDestination,
  SendToDestination,
} from "./TellDestinations";

/*
 * TELLING MASTER ADMINS WHEN SOMETHING ON THE SERVER STOPS WORKING - EACH
 * SUBJECT OF Types/ServerSending/ServerAlerts, FROM ITS EMAIL AND GLOBAL
 * PROBES TO ITS BACKUPS - AND WHEN IT IS RIGHT AGAIN (#6879, #9500,
 * #11323, #12788).
 *
 * Every five minutes, under the instance-health lease so two replicas never
 * tell twice: where the server stands (ServerSendingStatus) against what was
 * last told (GlobalConfig.serverAlertState), by the rules in
 * Types/ServerSending/ServerAlerts - only a change, and a day on a thing
 * that fails still, at most one message about a thing an hour, never
 * through the channel it is about, never to anyone but the master admins.
 * Each message goes through every channel master admins chose that the
 * server can send through now: a push to each master admin's own devices,
 * an SMS to the number they gave, and the Admin Notification Email. A
 * channel that refuses is logged and the others go on; nothing is thrown.
 * The state is written only when it changes.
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
 * Where the server's own Slack and Microsoft Teams apps stand (#13056) is
 * read as OneUptime Health reads it (WorkspaceAppHealthStatus): an app that
 * worked and fails is told, and when it works again.
 *
 * Which global probes stopped reporting while another still reports
 * (#12953) is read as OneUptime Health reads it
 * (GlobalProbesDisconnectedReader): each one is named once, and all of
 * them reporting again is told too.
 *
 * The server's own SMS, calls and push are read with the rest of where it
 * stands (ServerSendingStatus), and WhatsApp and Telegram from their own
 * statuses (#12938): one that stops sending is told, never through itself.
 *
 * When nothing master admins chose takes a message - nothing chosen, or a
 * push that found no device, as on a new server - each master admin's own
 * email carries it while the server's email works (#12787), as the
 * capacity emails do, unless a capacity email said it already
 * (CapacityEmailCoverage). And while nobody would be told that the
 * server's email stopped working, the log says so, an hour apart.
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
 *
 * Where the server's backups stand (#12788) is read as the server setup
 * checklist's Backups step reads it (BackupsAlertReader): one that failed
 * or stopped is told, and backups that work again. Then what OneUptime
 * Health finds to fix, from the findings' record (TellFindings): each
 * finding nothing above tells, once it opens, once a day while it stays,
 * and once it clears. What was told of each finding is kept beside the
 * subjects', in the same state.
 */

export const SERVER_ALERTS_JOB_NAME: string = "ServerAlerts:TellMasterAdmins";

// How each alert channel is sent through; the job's tests stand in for them.
export interface ServerAlertSenders {
  // Whether any of the master admins' devices took it.
  push: (data: {
    title: string;
    body: string;
    tag: string;
    // The page it opens (#12790).
    clickAction?: string | undefined;
  }) => Promise<boolean>;
  sms: (data: { to: Phone; text: string }) => Promise<boolean>;
  email: (data: { to: Email; title: string; body: string }) => Promise<boolean>;
  /*
   * One message to one alert destination (#12789), and the resolves one
   * did not take, again. Left out: ServerAlertDestinationSender's.
   */
  destination?: SendToDestination | undefined;
  resolvePendingAtDestination?: ResolvePendingAtDestination | undefined;
}

/*
 * As the Outage Notifications card's Send Test sends (ServerAlertSending):
 * a push to the master admins' own devices, and an SMS and an email
 * through the server's own settings.
 */
export const SERVER_ALERT_SENDERS: ServerAlertSenders = {
  push: async (data: {
    title: string;
    body: string;
    tag: string;
    clickAction?: string | undefined;
  }): Promise<boolean> => {
    return (await ServerAlertSending.push(data)).took;
  },
  sms: async (data: { to: Phone; text: string }): Promise<boolean> => {
    return (await ServerAlertSending.sms(data)).took;
  },
  email: async (data: {
    to: Email;
    title: string;
    body: string;
  }): Promise<boolean> => {
    return (await ServerAlertSending.email(data)).took;
  },
  destination: ServerAlertDestinationSender.send,
  resolvePendingAtDestination: ServerAlertDestinationSender.resolvePending,
};

/*
 * Each master admin's own email (#12787), one by one, through the email
 * sender: taken when any of them took it. Valkey under pressure and
 * PostgreSQL near its connection limit are said there by the capacity
 * emails already (CapacityEmailCoverage): while one speaks for the
 * message, it counts as told, and is not sent again. A reminder (#12788)
 * is sent all the same: a capacity email says it once, when it begins.
 */
const emailMasterAdmins: (data: {
  message: ServerAlertMessage;
  text: { title: string; body: string };
  senders: ServerAlertSenders;
  now: Date;
}) => Promise<boolean> = async (data: {
  message: ServerAlertMessage;
  text: { title: string; body: string };
  senders: ServerAlertSenders;
  now: Date;
}): Promise<boolean> => {
  if (
    !data.message.isReminder &&
    (await CapacityEmailCoverage.isToldByCapacityEmail({
      subject: data.message.subject,
      condition: data.message.condition,
      now: data.now,
    }))
  ) {
    return true;
  }

  let isTaken: boolean = false;

  for (const admin of await MasterAdminRecipients.readMasterAdmins()) {
    if (!admin.email) {
      continue;
    }

    try {
      if (
        await data.senders.email({
          to: admin.email,
          title: data.text.title,
          body: data.text.body,
        })
      ) {
        isTaken = true;
      }
    } catch (err) {
      logger.warn(
        `Could not email a master admin that ${data.message.subject} is ${data.message.condition}.`,
      );
      logger.warn(err);
    }
  }

  return isTaken;
};

const sendThrough: (data: {
  channel: ServerAlertChannel;
  message: ServerAlertMessage;
  text: { title: string; body: string };
  settings: ServerAlertSettings;
  senders: ServerAlertSenders;
  // The alert destinations (#12789), and the findings a message tells.
  destinations: TellDestinations;
  findings?: FindingAlertMessage | undefined;
  now: Date;
}) => Promise<boolean> = async (data: {
  channel: ServerAlertChannel;
  message: ServerAlertMessage;
  text: { title: string; body: string };
  settings: ServerAlertSettings;
  senders: ServerAlertSenders;
  destinations: TellDestinations;
  findings?: FindingAlertMessage | undefined;
  now: Date;
}): Promise<boolean> => {
  switch (data.channel) {
    case ServerAlertChannel.Push:
      return await data.senders.push({
        title: data.text.title,
        body: data.text.body,
        tag: `server-alert-${data.message.subject}`,
        // OneUptime Health, or the page of the one finding it tells of (#12790).
        clickAction: data.findings
          ? ServerAlertLinks.getFindingsPath(data.findings)
          : ServerAlertLinks.getHealthPath(),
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
    case ServerAlertChannel.Destinations:
      return data.findings
        ? await data.destinations.tellFindings({
            message: data.findings,
            text: data.text,
          })
        : await data.destinations.tellSubject({
            message: data.message,
            text: data.text,
          });
    case ServerAlertChannel.MasterAdmins:
      return await emailMasterAdmins({
        message: data.message,
        text: data.text,
        senders: data.senders,
        now: data.now,
      });
  }

  return false;
};

/*
 * When nobody would be told that the server's email stopped working - no
 * master admin has a device push reaches, and no number is texted - the
 * server log says so (#12787), at every LOG_LEVEL but OFF, an hour apart:
 * the Outage Notifications card and OneUptime Health say it to whoever
 * looks, and this to whoever reads the log. Never throws.
 */
const REACH_LOG_INTERVAL_MS: number = 60 * 60 * 1000;
let reachLoggedAt: number = 0;

const logWhenNobodyIsReached: (data: {
  now: Date;
  config: GlobalConfig | null;
  answer: ServerSendingStatusAnswer;
}) => Promise<void> = async (data: {
  now: Date;
  config: GlobalConfig | null;
  answer: ServerSendingStatusAnswer;
}): Promise<void> => {
  if (Math.abs(data.now.getTime() - reachLoggedAt) < REACH_LOG_INTERVAL_MS) {
    return;
  }

  try {
    const reach: ServerAlertReach = await ServerAlertReachReader.read({
      config: data.config,
      channels: data.answer.channels,
    });

    reachLoggedAt = data.now.getTime();

    if (reach.reachesWhenEmailFails) {
      return;
    }

    logger.warn(
      "Outage notifications reach nobody when this server's email stops working: no master admin has a device push reaches, and no number is texted. Sign in to the OneUptime app as a master admin, or give a number under Outage Notifications on Settings > Emails in the Admin Dashboard.",
      OPERATOR_NOTICE,
    );
  } catch (err) {
    logger.warn("Could not read whom outage notifications reach.");
    logger.warn(err);
  }
};

// For the tests: say it again at the next run.
export const forgetReachLogged: () => void = (): void => {
  reachLoggedAt = 0;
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
      const [primarySnapshot, queueSnapshot]: [
        RedisInfoSnapshot | null,
        RedisInfoSnapshot | null,
      ] = await Promise.all([
        getRedisInfoSnapshot(),
        getQueueRedisInfoSnapshot(),
      ]);
      /*
       * With what their counters grew by lately, so keys evicted a month
       * ago no longer keep the alert failing (#12769).
       */
      const [primary, queue]: [
        ValkeyInfoReading | null,
        ValkeyInfoReading | null,
      ] = await Promise.all([
        addValkeyCounterWindow(primarySnapshot, ValkeyInstance.Primary),
        addValkeyCounterWindow(queueSnapshot, ValkeyInstance.Queue),
      ]);

      return ServerAlertsUtil.evaluateValkeyPressure({
        primary,
        queue,
        // From the line ingest refuses telemetry at, as the doctor says (#12768).
        telemetryRefusePercent:
          readTelemetryIngestSheddingSettingsFromEnv().valkeyMemoryLimitPercent,
      });
    } catch (err) {
      logger.warn(
        "Could not read Valkey health; master admins are told nothing of Valkey pressure this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * PostgreSQL's connections in use against what OneUptime's role can open,
 * as the doctor and Health > Capacity count them (PostgresReadings,
 * #12770), or null when Postgres could not be read.
 */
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

      const counts: PostgresConnectionCounts =
        await readPostgresConnectionCounts((sql: string): Promise<unknown> => {
          return dataSource.query(sql);
        });

      const activeConnections: number | null = counts.backends;
      const maxConnections: number | null = counts.usableConnections;

      if (
        activeConnections === null ||
        maxConnections === null ||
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
 * Where the server's own Slack and Microsoft Teams apps stand (#13056), or
 * null when they could not be read: nothing is said of them this time.
 */
const readWorkspaceApps: () => Promise<ServerAlertWorkspaceAppsSignal | null> =
  async (): Promise<ServerAlertWorkspaceAppsSignal | null> => {
    try {
      return { statuses: await WorkspaceAppHealthStatus.readStatuses() };
    } catch (err) {
      logger.warn(
        "Could not read where the server's Slack and Microsoft Teams apps stand; master admins are told nothing of them this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * Where WhatsApp and Telegram stand (#12938), or null when they could not
 * be read: nothing is said of them this time.
 */
const readExtendedChannels: () => Promise<Array<ServerAlertExtendedChannel> | null> =
  async (): Promise<Array<ServerAlertExtendedChannel> | null> => {
    try {
      const statuses: Array<ServerExtendedChannelHealthStatus> =
        await ServerSendingStatus.getExtendedChannelStatuses();

      return statuses.map(
        (
          status: ServerExtendedChannelHealthStatus,
        ): ServerAlertExtendedChannel => {
          return {
            channel: status.channel,
            state: status.state,
            failingSince: status.failingSince,
            lastFailure: status.lastFailure,
          };
        },
      );
    } catch (err) {
      logger.warn(
        "Could not read where WhatsApp and Telegram stand; master admins are told nothing of them this time.",
      );
      logger.warn(err);
      return null;
    }
  };

/*
 * Where the server's backups stand (#12788), or null when they could not
 * be read: nothing is said of them this time.
 */
const readBackups: (data: {
  config: GlobalConfig | null;
  now: Date;
}) => Promise<ServerAlertBackupsSignal | null> = async (data: {
  config: GlobalConfig | null;
  now: Date;
}): Promise<ServerAlertBackupsSignal | null> => {
  try {
    return await BackupsAlertReader.read(data);
  } catch (err) {
    logger.warn(
      "Could not read where the server's backups stand; master admins are told nothing of them this time.",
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
      serverAlertDestinations: true,
      ...BACKUPS_ALERT_SELECT,
    },
    props: { isRoot: true },
  });

  // Where the alerts go beside the master admins (#12789).
  const destinationList: Array<ServerAlertDestination> =
    ServerAlertDestinationsUtil.read(config?.serverAlertDestinations);

  const settings: ServerAlertSettings = getServerAlertSettings({
    smsNumber: config?.serverAlertPhoneNumber?.toString() || null,
    isPushOn: config?.isServerAlertPushOn ?? null,
    adminNotificationEmail: config?.adminNotificationEmail?.toString() || null,
    isBillingEnabled: IsBillingEnabled,
    destinations: ServerAlertDestinationsUtil.getReachOf(destinationList),
  });

  const destinations: TellDestinations = new TellDestinations({
    destinations: destinationList,
    storedState:
      config?.serverAlertState?.[SERVER_ALERT_DESTINATIONS_STATE_KEY],
    send: senders.destination || ServerAlertDestinationSender.send,
    resolvePending:
      senders.resolvePendingAtDestination ||
      ServerAlertDestinationSender.resolvePending,
    server: Host || "OneUptime",
    links: ServerAlertLinks.getDestinationLinks(),
    now: now,
  });

  // What cleared while a destination did not answer, resolved there now.
  await destinations.resolvePending();

  const answer: ServerSendingStatusAnswer =
    await ServerSendingStatus.getAnswer();

  await logWhenNobodyIsReached({ now, config, answer });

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
      workspaceApps,
      extendedChannels,
      backups,
      clickhouseDisk,
    ]: [
      ServerAlertBackgroundWorkSignal | null,
      ServerAlertValkeySignal | null,
      ServerAlertPostgresConnectionsSignal | null,
      ServerAlertClickhouseBackpressureSignal | null,
      ServerAlertCustomChannelsSignal | null,
      ServerAlertWorkspaceAppsSignal | null,
      Array<ServerAlertExtendedChannel> | null,
      ServerAlertBackupsSignal | null,
      ServerAlertClickhouseDiskSignal | null,
    ] = await Promise.all([
      readBackgroundWork(),
      readValkeyPressure(),
      readPostgresConnections(),
      readClickhouseBackpressure(),
      readCustomChannels(),
      readWorkspaceApps(),
      readExtendedChannels(),
      readBackups({ config, now }),
      readClickhouseDisk(),
    ]);

    clusterSignals = {
      backgroundWork,
      valkeyPressure,
      postgresConnections,
      clickhouseBackpressure,
      customChannels,
      workspaceApps,
      extendedChannels,
      backups,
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

  // Where the words say to look, by its address (#12790).
  const healthUrl: string | undefined = ServerAlertLinks.getHealthUrlForText();

  for (const message of plan.messages) {
    const text: { title: string; body: string } = linkServerAlertSeeWhy(
      ServerAlertsUtil.getText({
        message: message,
        serverName: Host || "OneUptime",
        probes: answer.globalProbes,
        globalProbesBehind: globalProbesBehind,
        probeWorkRefusals: probeWorkRefusals,
        clusterSignals: clusterSignals,
        now: now,
        answer: answer,
      }),
      healthUrl,
    );

    const sentThrough: Array<ServerAlertChannel> = [];

    for (const channel of message.channels) {
      // Each master admin's own email only when nothing else took it (#12787).
      if (
        channel === ServerAlertChannel.MasterAdmins &&
        sentThrough.length > 0
      ) {
        continue;
      }

      try {
        if (
          await sendThrough({
            channel,
            message,
            text,
            settings,
            senders,
            destinations,
            now,
          })
        ) {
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

  // What OneUptime Health finds to fix (#12788), through the same channels.
  const findings: FindingsTold = await tellFindings({
    storedState: config?.serverAlertState?.[FINDING_ALERTS_STATE_KEY],
    answer: answer,
    settings: settings,
    serverName: Host || "OneUptime",
    healthUrl: healthUrl,
    now: now,
    send: async (data: {
      channel: ServerAlertChannel;
      message: ServerAlertMessage;
      text: { title: string; body: string };
      findings: FindingAlertMessage;
    }): Promise<boolean> => {
      return await sendThrough({
        ...data,
        settings,
        senders,
        destinations,
        now,
      });
    },
  });

  hasStateChanged =
    hasStateChanged || findings.hasStateChanged || destinations.hasStateChanged;

  if (!hasStateChanged) {
    return;
  }

  /*
   * Set by name, as GlobalConfigService sets its other JSON columns: a JSON
   * value spelled out in a PartialEntity is a type too deep to check.
   */
  const update: PartialEntity<GlobalConfig> = {};

  (update as Record<string, unknown>)["serverAlertState"] = {
    ...ServerAlertsUtil.toJSON(state),
    // What was told of each finding, kept beside the subjects' (#12788).
    [FINDING_ALERTS_STATE_KEY]: FindingAlertsUtil.toJSON(findings.state),
    // What each alert destination has open (#12789), when any has.
    ...(destinations.hasOpen()
      ? { [SERVER_ALERT_DESTINATIONS_STATE_KEY]: destinations.toJSON() }
      : {}),
  };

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
