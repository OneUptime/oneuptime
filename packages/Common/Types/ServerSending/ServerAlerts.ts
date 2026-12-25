import CustomChannelAlerts, {
  ServerAlertCustomChannelsSignal,
} from "../CustomNotificationChannel/CustomChannelAlerts";
import BackupAlerts, { ServerAlertBackupsSignal } from "./BackupAlerts";
import {
  InstallationHealthProbeBehind,
  InstallationHealthValkeySnapshot,
  POSTGRES_CONNECTIONS_FIX_PERCENT,
} from "../InstallationHealth/InstallationHealth";
import {
  POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
  VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
  isValkeyMemoryShareAtFixLine,
} from "../InstanceHealth/HealthThresholds";
import ValkeyCountersUtil, {
  ValkeyRecentCount,
} from "../InstanceHealth/ValkeyCounters";
import InstanceCapacityUtil, {
  CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT,
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityClickhouseDiskSettings,
  InstanceCapacityResult,
} from "../InstanceCapacity/InstanceCapacity";
import QueueWorkersHealthUtil, {
  InstallationHealthQueue,
  NOTIFICATIONS_QUEUE,
  PAGING_QUEUE,
  QueueWorkersVerdict,
} from "../InstallationHealth/QueueWorkersHealth";
import { JSONObject } from "../JSON";
import ProbeBehindUtil, {
  ProbeBehindBy,
  ProbeBehindWork,
} from "../Probe/ProbeBehind";
import ProbeWorkRefusalsUtil, {
  ProbeWorkRefusal,
  ProbeWorkRefusals,
} from "../Probe/ProbeWorkRefusals";
import GlobalProbesDisconnectedUtil, {
  GlobalProbesDisconnected,
  GlobalProbesStoppedNotice,
} from "../Probe/GlobalProbesDisconnected";
import ServerChannelAlerts, {
  ServerAlertExtendedChannel,
} from "./ServerChannelAlerts";
import WorkspaceAppAlerts, {
  ServerAlertWorkspaceAppsSignal,
} from "./WorkspaceAppAlerts";
import { WorkspaceApp } from "../Workspace/WorkspaceAppHealth";
import GlobalRunnerHeartbeatsUtil, {
  GlobalRunnersOutage,
} from "../Runner/GlobalRunnerHeartbeats";
import { SERVER_ALERT_SEE_WHY } from "./ServerAlertSeeWhy";
import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "./ServerSendingStatus";

/*
 * TELLING MASTER ADMINS, THROUGH ANOTHER CHANNEL, WHEN SOMETHING ON THE
 * SERVER STOPS WORKING: ITS EMAIL, ITS GLOBAL PROBES, AND EACH OF THE
 * THINGS BELOW (#6879, #12788).
 *
 * The banner says "Email is failing" or "No global probe is reporting" to a
 * master admin who opens the product. Nobody was told while nobody looked:
 * the server's notices to its admins go by email, so they stop exactly when
 * email does. So a worker job (Workers/Jobs/ServerAlerts) reads where the
 * server stands (ServerSendingStatus) every few minutes, and tells the
 * master admins when one of these things changes - each a subject
 * (ServerAlertSubject) with a sentence of its own on the card where master
 * admins choose where they go (ServerAlertsCard, #12804):
 *
 *   - email:          working -> failing, and failing -> working again;
 *   - global probes:  some reporting -> none, and none -> some again;
 *   - global probes behind (#9500): all keeping up -> one behind, its
 *     monitors checked or its network devices polled later than their
 *     interval (Types/Probe/ProbeBehind, read by GlobalProbesBehind), and
 *     one behind -> all keeping up again. Said of the reporting probes
 *     only: while none reports, the line above says more.
 *   - a global probe that stops (#12953): all reporting -> one Disconnected
 *     while another still reports, naming it, and all reporting again
 *     (Types/Probe/GlobalProbesDisconnected). Each probe is told of once
 *     (ServerAlertSubjectState.about): another that stops while one is
 *     down is told of too, one that flaps is not told of again, and those
 *     still stopped are named in the reminder a day on (#12788). Said while
 *     another reports only: while none does, the line above says more.
 *   - global Runners (#12963): none offline -> one that has not heartbeated
 *     for the alive window, and none offline again, from the marks Workers
 *     Runner:UpdateLiveStatus keeps (Types/Runner/GlobalRunnerHeartbeats).
 *     Said of a global Runner that heartbeated once only, and not in the
 *     grace after OneUptime's own downtime.
 *   - probe work refused (#11323): App replicas handing the probes their
 *     work -> one answering most probe requests for it busy, and back
 *     (Types/Probe/ProbeWorkRefusals, read by ProbeSchedulingFleetMetrics),
 *     with which replicas, since when, and how many probes they refused.
 *     On 27 November 2026 every replica of OneUptime Cloud did for twelve
 *     hours, and nothing here said so: a server whose probes are all
 *     custom ones heard nothing at all. A replica is said to refuse once
 *     it has for minutes (ProbeSchedulingRefusalAlarm), and the work to be
 *     handed out again only once no replica has refused for
 *     REFUSAL_EPISODE_QUIET_MS. While one stopped refusing less than that
 *     ago, nothing changes: one that flaps is told of once, and a burst of
 *     a few minutes that is over before anyone looks is not told at all.
 *   - background work (#12784): a server takes the jobs of paging,
 *     notifications and the scheduled jobs, on time -> no server takes a
 *     queue's jobs, or its scheduled jobs are more than five minutes late
 *     (QueueWorkersHealth), and back. Read by the job, and - since a queue
 *     job cannot run while no server takes jobs - by a timer every server
 *     with the workers' jobs keeps (ServerAlertsStandby).
 *   - custom channels (#12943): every channel that is on delivering ->
 *     one whose pages fail, and back (CustomChannelAlerts). A custom
 *     channel is often how a page reaches a phone at all, and its failures
 *     went to the server's log alone.
 *   - the server's own Slack app and Microsoft Teams app (#13056): one that
 *     worked with its settings -> Entra or Slack refusing it, the Bot
 *     Framework refusing its bot, or its bot what Teams sends it - and
 *     back (WorkspaceAppAlerts). Every project uses the one app, so it
 *     fails for all of them at once. One never set up, set up in part, or
 *     that never worked with its settings is OneUptime Health's to say.
 *   - SMS, calls, push, WhatsApp and Telegram (#12938): each of the
 *     server's own channels that pages people, working -> failing, and
 *     back (ServerChannelAlerts), with for how long and, for SMS and
 *     calls, Twilio's error code and what it means.
 *   - backups (#12788): backed up -> the last backup failed, none for a
 *     week, or the Enterprise Edition's schedule stopped making them
 *     (#13089), and back (BackupAlerts), as the server setup checklist's
 *     Backups step says it. Never set up says nothing.
 *   - what OneUptime Health finds to fix (#12788): each finding nothing
 *     above tells, once it opens, once a day while it stays and once it
 *     clears (FindingAlerts, read by the job from the findings' record).
 *
 * Through what, as master admins chose on Settings > Emails: a push to the
 * master admins' own devices, an SMS to the number they gave, the Admin
 * Notification Email, and - only when none of those took it - each master
 * admin's own email (#12787). Never through the channel it
 * is about (email is never told by email, SMS never by SMS, push never by
 * push), never through one the server
 * cannot send through right now, and never to anyone but the master admins:
 * no project member is ever paged.
 *
 * Only a change is told (and a reminder, below). The all-clear of a thing
 * master admins were told stopped goes out on the next look (#13065): it
 * also closes what the alert destinations opened - PagerDuty's and
 * Opsgenie's incidents, a OneUptime project's alert - which stayed open,
 * and kept escalating, for the hour the all-clear waited. Anything else
 * waits until an hour after the last message about the thing
 * (SERVER_ALERT_MIN_INTERVAL_MS), and is said then only if it still holds,
 * so email that flaps is told at most twice an hour - that it stopped and
 * that it works again - in the state it settled on. The first look at a
 * thing - a new server, or the first run after an upgrade - notes where it
 * stands, and tells one already failing once (#12787; getFirstLook). A change
 * no channel can carry is not told, nothing is thrown, and it goes out once
 * a channel can carry it. A thing master admins were told stopped, and
 * that fails still, is told again a day after it was last told
 * (SERVER_ALERT_REMINDER_MS, #12788), with for how long - but scheduled
 * backups a master admin turned off, told once (#13089). What was last
 * told is kept on the server (GlobalConfig.serverAlertState), written only
 * when it changes.
 *
 * Pure: the job, its tests and the Admin Dashboard read the same rules.
 */

export enum ServerAlertSubject {
  Email = "email",
  /*
   * The server's own SMS, calls and push, which page people at night, and
   * its WhatsApp and Telegram (#12938, ServerChannelAlerts).
   */
  SMS = "sms",
  Call = "call",
  Push = "push",
  WhatsApp = "whatsapp",
  Telegram = "telegram",
  // A custom notification channel that stops delivering pages (#12943).
  CustomChannels = "customChannels",
  // The server's own Slack app and Microsoft Teams app, every project's (#13056, WorkspaceAppAlerts).
  SlackApp = "slackApp",
  MicrosoftTeamsApp = "microsoftTeamsApp",
  GlobalProbes = "globalProbes",
  GlobalProbesBehind = "globalProbesBehind",
  // A global probe that stopped reporting while another still reports (#12953).
  GlobalProbesDisconnected = "globalProbesDisconnected",
  // A global Runner that stopped heartbeating (#12963).
  GlobalRunners = "globalRunners",
  // App replicas refusing the probes their work (#11323).
  ProbeWorkRefused = "probeWorkRefused",
  /*
   * No server takes jobs from paging's, notifications' or the scheduled
   * jobs' queue, or their scheduled jobs are late (#12784, #12927).
   */
  BackgroundWork = "backgroundWork",
  // Valkey / Queue Valkey under critical memory, eviction, or wrong policy (#12025).
  ValkeyPressure = "valkeyPressure",
  // PostgreSQL connections near max_connections (#12025).
  PostgresConnections = "postgresConnections",
  // ClickHouse refusing telemetry inserts under backpressure (#12025).
  ClickhouseBackpressure = "clickhouseBackpressure",
  // ClickHouse's disk almost full: critical on Health > Capacity (#12783).
  ClickhouseDisk = "clickhouseDisk",
  // The last backup failed, or none for a week (#12788, BackupAlerts).
  Backups = "backups",
  /*
   * What OneUptime Health finds to fix that nothing above tells (#12788):
   * told finding by finding (FindingAlerts), never by getCondition.
   */
  HealthFindings = "healthFindings",
}

export interface ServerAlertValkeySnapshot
  extends InstallationHealthValkeySnapshot {
  memoryUtilizationPercent?: number | null | undefined;
}

export interface ServerAlertValkeySignal {
  isFailing: boolean;
  // "Valkey" or "Queue Valkey" when failing.
  instance?: string | undefined;
  // Concise reason included in the SMS/push/email alert body.
  reason?: string | undefined;
}

export interface ServerAlertPostgresConnectionsSignal {
  isFailing: boolean;
  activeConnections?: number | undefined;
  maxConnections?: number | undefined;
  utilizationPercent?: number | undefined;
}

export interface ServerAlertClickhouseBackpressureSignal {
  isFailing: boolean;
}

/*
 * ClickHouse's fullest disk (#12783): failing from the capacity check's
 * critical line (90%, or the ClickHouse page's threshold when higher),
 * working again five points below it.
 */
export interface ServerAlertClickhouseDiskSignal {
  isFailing: boolean;
  host: string;
  diskName: string;
  percent: number;
  criticalPercent: number;
}

// The queues of paging, notifications and the scheduled jobs (#12784).
export interface ServerAlertBackgroundWorkSignal {
  isFailing: boolean;
  // The queues no server takes jobs from, the ones a stop hurts most first.
  withoutWorkers: Array<string>;
  // The queue with the most scheduled jobs more than five minutes late.
  overdue: { name: string; count: number } | null;
}

export interface ServerAlertClusterSignals {
  backgroundWork?: ServerAlertBackgroundWorkSignal | null | undefined;
  valkeyPressure?: ServerAlertValkeySignal | null | undefined;
  postgresConnections?: ServerAlertPostgresConnectionsSignal | null | undefined;
  // The global Runners marked offline (#12963, GlobalRunnerHeartbeats.getOutage).
  globalRunners?: GlobalRunnersOutage | null | undefined;
  // The global probes stopped, and those reporting (#12953, GlobalProbesDisconnectedReader).
  globalProbesDisconnected?: GlobalProbesDisconnected | null | undefined;
  clickhouseBackpressure?:
    | ServerAlertClickhouseBackpressureSignal
    | null
    | undefined;
  // The custom notification channels that are on, and how their pages go (#12943).
  customChannels?: ServerAlertCustomChannelsSignal | null | undefined;
  // Where the server's own Slack and Microsoft Teams apps stand (#13056).
  workspaceApps?: ServerAlertWorkspaceAppsSignal | null | undefined;
  // Where WhatsApp and Telegram stand (#12938).
  extendedChannels?: Array<ServerAlertExtendedChannel> | null | undefined;
  // Where the server's backups stand (#12788, BackupAlerts.evaluate).
  backups?: ServerAlertBackupsSignal | null | undefined;
  clickhouseDisk?: ServerAlertClickhouseDiskSignal | null | undefined;
}

export enum ServerAlertCondition {
  Working = "working",
  Failing = "failing",
}

export enum ServerAlertChannel {
  Push = "push",
  SMS = "sms",
  Email = "email",
  /*
   * The alert destinations master admins added (#12789,
   * ServerAlertDestinations): a webhook, Slack, Microsoft Teams,
   * PagerDuty, Opsgenie or a OneUptime project. Each message goes to every
   * one of them that may carry it, over the network, through none of the
   * server's own channels.
   */
  Destinations = "destinations",
  /*
   * Each master admin's own email (#12787): tried last, and only when
   * nothing master admins chose took the message.
   */
  MasterAdmins = "masterAdmins",
}

/*
 * At most one message about a thing in this long, but for the all-clear
 * after a failing message, which goes out on the next look (#13065).
 */
export const SERVER_ALERT_MIN_INTERVAL_MS: number = 60 * 60 * 1000;

/*
 * A thing that still fails is told again this long after it was last told
 * (#12788), as OneUptime Health's findings are (FindingAlerts): one
 * message when it stops, one a day while it stays, one when it works.
 */
export const SERVER_ALERT_REMINDER_MS: number = 24 * 60 * 60 * 1000;

/*
 * Where a probe behind is explained, and its fix: the finding OneUptime
 * Health lists for it. Short, so the message fits in one SMS. The job puts
 * OneUptime Health's address in its place (ServerAlertSeeWhy, #12790).
 */
const BEHIND_SEE_WHY: string = SERVER_ALERT_SEE_WHY;

// The replicas a message about refused probe work names; the rest are counted.
const REFUSING_REPLICAS_NAMED: number = 2;

/*
 * How long, in the largest whole unit that fits, as a probe's lateness is
 * said (ProbeBehindUtil.getBehindByAmount): "12 minutes", "11 hours", "2
 * days". A message says how long rather than since what time: it goes to
 * every master admin at once, and to a number and an address that are
 * nobody's, so no one reader's zone and clock would be right for all of
 * them. OneUptime Health says when, on each reader's own.
 */
const forHowLong: (ms: number) => string = (ms: number): string => {
  const amount: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
    Math.max(0, ms),
  );

  return `${amount.count} ${amount.unit}${amount.count === 1 ? "" : "s"}`;
};

// What the job keeps of one thing: what it last told, when, and its last try.
export interface ServerAlertSubjectState {
  told: ServerAlertCondition;
  // When it was last told, through any channel.
  toldAt: string | null;
  // When it was last tried, told or not.
  triedAt: string | null;
  /*
   * Of a thing told of one by one - the global probes that stopped
   * (#12953) - those the messages named while it was told failing. Left
   * out for every other thing.
   */
  about?: Array<string> | undefined;
  /*
   * While it fails: when master admins were first told it stopped, so a
   * reminder says for how long (#12788). Left out otherwise.
   */
  since?: string | undefined;
}

export type ServerAlertState = {
  [subject in ServerAlertSubject]?: ServerAlertSubjectState | undefined;
};

/*
 * How many alert destinations there are (#12789): those that reach people
 * elsewhere - a webhook, Slack, Microsoft Teams, PagerDuty, Opsgenie,
 * another OneUptime - and the projects on this server, whose on-call pages
 * go out through this server's own channels and background work.
 */
export interface ServerAlertDestinationReach {
  elsewhere: number;
  onThisServer: number;
}

// Where master admins chose the alerts go (Settings > Emails).
export interface ServerAlertSettings {
  smsNumber: string | null;
  isPushOn: boolean;
  adminNotificationEmail: string | null;
  /*
   * Whether each master admin's own email carries what nothing they chose
   * can (#12787): on wherever anything goes, off on OneUptime Cloud until
   * its operator chooses. Left out: off.
   */
  isMasterAdminsFallbackOn?: boolean | undefined;
  // The alert destinations master admins added (#12789). Left out: none.
  destinations?: ServerAlertDestinationReach | undefined;
}

/*
 * Whether master admins get the alerts as push notifications while nobody
 * chose: yes on a self-hosted server, no on OneUptime Cloud.
 */
export const isServerAlertPushOnByDefault: (
  isBillingEnabled: boolean,
) => boolean = (isBillingEnabled: boolean): boolean => {
  return !isBillingEnabled;
};

/*
 * Where the alerts go, from what master admins chose (null: nobody chose).
 * On OneUptime Cloud nothing goes anywhere until its operator turns push on
 * or gives a number: the Admin Notification Email alone does not opt in.
 */
export const getServerAlertSettings: (data: {
  smsNumber: string | null;
  isPushOn: boolean | null;
  adminNotificationEmail: string | null;
  isBillingEnabled: boolean;
  /*
   * The alert destinations added (#12789): a choice of their own, so they
   * carry the alerts on OneUptime Cloud too. Left out: none.
   */
  destinations?: ServerAlertDestinationReach | undefined;
}) => ServerAlertSettings = (data: {
  smsNumber: string | null;
  isPushOn: boolean | null;
  adminNotificationEmail: string | null;
  isBillingEnabled: boolean;
  destinations?: ServerAlertDestinationReach | undefined;
}): ServerAlertSettings => {
  const destinations: Partial<ServerAlertSettings> = data.destinations
    ? { destinations: data.destinations }
    : {};

  if (data.isBillingEnabled && data.isPushOn !== true && !data.smsNumber) {
    return {
      smsNumber: null,
      isPushOn: false,
      adminNotificationEmail: null,
      isMasterAdminsFallbackOn: false,
      ...destinations,
    };
  }

  return {
    smsNumber: data.smsNumber || null,
    isPushOn:
      data.isPushOn === null
        ? isServerAlertPushOnByDefault(data.isBillingEnabled)
        : data.isPushOn,
    adminNotificationEmail: data.adminNotificationEmail || null,
    isMasterAdminsFallbackOn: true,
    ...destinations,
  };
};

// A message to send: what changed, and the channels that may carry it.
export interface ServerAlertMessage {
  subject: ServerAlertSubject;
  condition: ServerAlertCondition;
  channels: Array<ServerAlertChannel>;
  /*
   * Of a thing told of one by one (#12953), those the message names: the
   * global probes that stopped since the last message, or those back.
   */
  about?: Array<string> | undefined;
  /*
   * That it still fails, a day after master admins were told (#12788),
   * and since when they were first told; left out for a change.
   */
  isReminder?: boolean | undefined;
  since?: string | undefined;
}

export interface ServerAlertPlan {
  messages: Array<ServerAlertMessage>;
  // The state with any first look noted; written only when it changed.
  state: ServerAlertState;
  hasStateChanged: boolean;
}

const SUBJECTS: ReadonlyArray<ServerAlertSubject> = [
  ServerAlertSubject.Email,
  ServerAlertSubject.SMS,
  ServerAlertSubject.Call,
  ServerAlertSubject.Push,
  ServerAlertSubject.WhatsApp,
  ServerAlertSubject.Telegram,
  ServerAlertSubject.CustomChannels,
  ServerAlertSubject.SlackApp,
  ServerAlertSubject.MicrosoftTeamsApp,
  ServerAlertSubject.GlobalProbes,
  ServerAlertSubject.GlobalProbesBehind,
  ServerAlertSubject.GlobalProbesDisconnected,
  ServerAlertSubject.GlobalRunners,
  ServerAlertSubject.ProbeWorkRefused,
  ServerAlertSubject.BackgroundWork,
  ServerAlertSubject.ValkeyPressure,
  ServerAlertSubject.PostgresConnections,
  ServerAlertSubject.ClickhouseBackpressure,
  ServerAlertSubject.ClickhouseDisk,
  ServerAlertSubject.Backups,
  ServerAlertSubject.HealthFindings,
];

// The server's own channel each alert channel goes out through.
const SENDING_CHANNEL_OF: {
  [channel in ServerAlertChannel]: ServerSendingChannel | null;
} = {
  [ServerAlertChannel.Push]: ServerSendingChannel.Push,
  [ServerAlertChannel.SMS]: ServerSendingChannel.SMS,
  [ServerAlertChannel.Email]: ServerSendingChannel.Email,
  // Over the network, through none of the server's own channels (#12789).
  [ServerAlertChannel.Destinations]: null,
  [ServerAlertChannel.MasterAdmins]: ServerSendingChannel.Email,
};

/*
 * What stops a project on this server from paging its on-call (#12789):
 * its pages go out through the server's own email, SMS, calls, push and
 * other channels, by its background work, from records in PostgreSQL and
 * jobs in Valkey. An alert destination that is a project on this server
 * never carries these: it would be told through what stopped.
 */
const SUBJECTS_PAGED_THROUGH_THIS_SERVER: ReadonlyArray<ServerAlertSubject> = [
  ServerAlertSubject.Email,
  ServerAlertSubject.SMS,
  ServerAlertSubject.Call,
  ServerAlertSubject.Push,
  ServerAlertSubject.WhatsApp,
  ServerAlertSubject.Telegram,
  ServerAlertSubject.CustomChannels,
  /*
   * A Teams app Entra refuses fails every Teams post, the Teams messages
   * people get as an on-call method too (#13056). A Slack app that fails
   * refuses what Slack sends, and new connections: its posts go out.
   */
  ServerAlertSubject.MicrosoftTeamsApp,
  ServerAlertSubject.BackgroundWork,
  ServerAlertSubject.ValkeyPressure,
  ServerAlertSubject.PostgresConnections,
];

export const isServerAlertPagedThroughThisServer: (
  subject: ServerAlertSubject,
) => boolean = (subject: ServerAlertSubject): boolean => {
  return SUBJECTS_PAGED_THROUGH_THIS_SERVER.includes(subject);
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && !Number.isNaN(Date.parse(value))
    ? value
    : null;
};

const readSubjectState: (value: unknown) => ServerAlertSubjectState | null = (
  value: unknown,
): ServerAlertSubjectState | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const json: JSONObject = value as JSONObject;

  if (
    !Object.values(ServerAlertCondition).includes(
      json["told"] as ServerAlertCondition,
    )
  ) {
    return null;
  }

  const about: unknown = json["about"];
  const since: string | null = readTime(json["since"]);

  return {
    told: json["told"] as ServerAlertCondition,
    toldAt: readTime(json["toldAt"]),
    triedAt: readTime(json["triedAt"]),
    // Those named of a thing told of one by one (#12953).
    ...(Array.isArray(about)
      ? {
          about: about.filter((id: unknown): id is string => {
            return typeof id === "string";
          }),
        }
      : {}),
    // Kept only while it fails, and only when it was kept (#12788).
    ...(since && json["told"] === ServerAlertCondition.Failing
      ? { since: since }
      : {}),
  };
};

export default class ServerAlertsUtil {
  /*
   * What is kept on the server, read strictly: anything it cannot read is
   * as if nothing had been told, and is noted again at the next look.
   */
  public static readState(value: unknown): ServerAlertState {
    const state: ServerAlertState = {};

    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return state;
    }

    for (const subject of SUBJECTS) {
      const subjectState: ServerAlertSubjectState | null = readSubjectState(
        (value as JSONObject)[subject],
      );

      if (subjectState) {
        state[subject] = subjectState;
      }
    }

    return state;
  }

  public static toJSON(state: ServerAlertState): JSONObject {
    return JSON.parse(JSON.stringify(state)) as JSONObject;
  }

  /*
   * Background work, from what was read of the queues of paging,
   * notifications and the scheduled jobs (QueueLiveness): stopped when no
   * server takes a queue's jobs, late when its scheduled jobs are, by
   * OneUptime Health's own rules (QueueWorkersHealth). A queue whose
   * workers Valkey would not count is never said to have none. Null when
   * nothing was read.
   */
  public static evaluateBackgroundWork(
    queues: ReadonlyArray<InstallationHealthQueue> | null | undefined,
  ): ServerAlertBackgroundWorkSignal | null {
    const read: Array<InstallationHealthQueue> = (queues || []).filter(
      (queue: InstallationHealthQueue): boolean => {
        return (
          typeof queue.workers === "number" || typeof queue.overdue === "number"
        );
      },
    );

    if (read.length === 0) {
      return null;
    }

    const verdict: QueueWorkersVerdict = QueueWorkersHealthUtil.judge(read);

    return {
      isFailing: verdict.withoutWorkers.length > 0 || verdict.overdue !== null,
      withoutWorkers: verdict.withoutWorkers,
      overdue: verdict.overdue,
    };
  }

  /*
   * Evaluate primary and optional Queue Valkey snapshots for critical
   * Day 2 pressure: wrong eviction policy (not noeviction), memory where
   * OneUptime Health calls it something to fix (HealthThresholds, #12768:
   * VALKEY_MEMORY_FIX_PERCENT of maxmemory, or the line ingest refuses
   * telemetry at, on the Valkey that holds the queue, when lower), or
   * keys evicted lately: in the last half hour, not since Valkey started
   * (ValkeyCounters, #12769), so it recovers by itself once evictions
   * stop. Working again only once every Valkey is below
   * VALKEY_MEMORY_NEAR_LIMIT_PERCENT, and null in between, so a Valkey that
   * hovers at the line is told of once. Returns null when neither Valkey
   * snapshot was read.
   */
  public static evaluateValkeyPressure(data: {
    primary?: ServerAlertValkeySnapshot | null | undefined;
    queue?: ServerAlertValkeySnapshot | null | undefined;
    /*
     * The share of maxmemory at which ingest refuses telemetry
     * (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT) on the Valkey that
     * holds the queue: the Queue Valkey when it was read, else the
     * primary. 0 or left out: refusing is off.
     */
    telemetryRefusePercent?: number | undefined;
  }): ServerAlertValkeySignal | null {
    const entries: Array<{
      instance: string;
      snapshot: ServerAlertValkeySnapshot;
    }> = [];
    let isNearLimit: boolean = false;

    if (data.primary) {
      entries.push({ instance: "Valkey", snapshot: data.primary });
    }

    if (data.queue) {
      entries.push({ instance: "Queue Valkey", snapshot: data.queue });
    }

    if (entries.length === 0) {
      return null;
    }

    for (const entry of entries) {
      const policy: string = (entry.snapshot.maxMemoryPolicy || "").trim();

      if (
        policy &&
        policy.toLowerCase() !== "noeviction" &&
        policy.toLowerCase() !== "unknown"
      ) {
        return {
          isFailing: true,
          instance: entry.instance,
          reason: `maxmemory-policy is ${policy}, not noeviction`,
        };
      }

      const usedBytes: number = entry.snapshot.usedMemoryInBytes ?? 0;
      const maxBytes: number = entry.snapshot.maxMemoryInBytes ?? 0;

      const usedPercent: number | null =
        entry.snapshot.memoryUtilizationPercent !== null &&
        entry.snapshot.memoryUtilizationPercent !== undefined
          ? entry.snapshot.memoryUtilizationPercent
          : maxBytes > 0
            ? (usedBytes / maxBytes) * 100
            : null;

      if (
        isValkeyMemoryShareAtFixLine({
          percent: usedPercent,
          telemetryRefusePercent:
            entry.snapshot === (data.queue || data.primary)
              ? data.telemetryRefusePercent
              : 0,
        })
      ) {
        return {
          isFailing: true,
          instance: entry.instance,
          reason: `memory is at ${Math.round(usedPercent ?? 0)}% of its limit`,
        };
      }

      if (
        usedPercent !== null &&
        usedPercent >= VALKEY_MEMORY_NEAR_LIMIT_PERCENT
      ) {
        isNearLimit = true;
      }

      const evicted: ValkeyRecentCount | null = ValkeyCountersUtil.getRecent({
        total: entry.snapshot.evictedKeys,
        inWindow: entry.snapshot.counterWindow?.evictedKeys,
        windowSeconds: entry.snapshot.counterWindow?.seconds,
        uptimeInSeconds: entry.snapshot.uptimeInSeconds,
      });

      if (evicted && evicted.count > 0) {
        return {
          isFailing: true,
          instance: entry.instance,
          reason: ValkeyCountersUtil.describe({
            counted: evicted,
            things: "keys",
            happened: "evicted",
          }),
        };
      }
    }

    // Between the lines, what was last told stands (#12768).
    if (isNearLimit) {
      return null;
    }

    return { isFailing: false };
  }

  /*
   * Evaluate PostgreSQL active vs max_connections against the critical Fix
   * threshold (>=90%, HealthThresholds' POSTGRES_CONNECTIONS_FIX_PERCENT).
   * Working again only below POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT, and
   * null in between, so a count that hovers at the line is told of once
   * (#12768). Returns null when connection counts could not be read.
   */
  public static evaluatePostgresConnections(
    data:
      | {
          activeConnections: number;
          maxConnections: number;
        }
      | null
      | undefined,
  ): ServerAlertPostgresConnectionsSignal | null {
    if (!data || data.maxConnections <= 0) {
      return null;
    }

    // Judged unrounded, as the doctor and Capacity judge it (#12768).
    const share: number = (data.activeConnections / data.maxConnections) * 100;
    const utilizationPercent: number = Math.round(share);
    const isFailing: boolean = share >= POSTGRES_CONNECTIONS_FIX_PERCENT;

    if (!isFailing && share >= POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT) {
      return null;
    }

    return {
      isFailing: isFailing,
      activeConnections: data.activeConnections,
      maxConnections: data.maxConnections,
      utilizationPercent,
    };
  }

  /*
   * ClickHouse's disk (#12783), its fullest disk found as Health > Capacity
   * finds it (InstanceCapacityUtil.evaluateClickhouseDisk): failing once it
   * is critical there, working again five points below that, and null in
   * between, so a disk that hovers at the line is told of once. Null too
   * when its disks could not be read, or none is a writable local disk, or
   * a master admin turned its notification off on the ClickHouse page.
   */
  public static evaluateClickhouseDisk(data: {
    disks: Array<InstanceCapacityClickhouseDiskReading> | null | undefined;
    settings?: InstanceCapacityClickhouseDiskSettings | undefined;
  }): ServerAlertClickhouseDiskSignal | null {
    if (data.settings?.isNotificationOn === false) {
      return null;
    }

    const result: InstanceCapacityResult =
      InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: data.disks,
        settings: data.settings,
        wasNearLimit: false,
      });

    if (!result.clickhouseDisk) {
      return null;
    }

    const criticalPercent: number = InstanceCapacityUtil.getCriticalPercent(
      InstanceCapacityUtil.getClickhouseDiskNearLimitPercent(data.settings),
    );
    const percent: number = result.clickhouseDisk.percent;
    const signal: ServerAlertClickhouseDiskSignal = {
      isFailing: percent >= criticalPercent,
      host: result.clickhouseDisk.host,
      diskName: result.clickhouseDisk.diskName,
      percent: percent,
      criticalPercent: criticalPercent,
    };

    if (
      !signal.isFailing &&
      percent >= criticalPercent - CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT
    ) {
      return null;
    }

    return signal;
  }

  /*
   * Where a thing stands now, or null when there is nothing to say of it:
   * email not set up, or not tried since its settings changed; a server
   * with no global probes; global probes behind that could not be read, or
   * while none of them reports.
   *
   * globalProbesBehind: the reporting global probes that are behind
   * (GlobalProbesBehind), each kind of work an entry; null or left out
   * when they were not read.
   *
   * probeWorkRefusals: the App replicas in an episode of refusing the
   * probes their work (ProbeSchedulingFleetMetrics.readWorkRefusals); null
   * or left out when they could not be read. Failing while one still
   * refuses, working once none is in an episode, and nothing to say in
   * between - one stopped refusing less than REFUSAL_EPISODE_QUIET_MS ago
   * - so what was last told stands (see the top of this file).
   *
   * clusterSignals: Valkey pressure, PostgreSQL connection saturation, and
   * ClickHouse insert backpressure; any unread signal is null or omitted.
   */
  public static getCondition(
    subject: ServerAlertSubject,
    answer: ServerSendingStatusAnswer,
    globalProbesBehind?: Array<InstallationHealthProbeBehind> | null,
    probeWorkRefusals?: ProbeWorkRefusals | null,
    clusterSignals?: ServerAlertClusterSignals | null,
  ): ServerAlertCondition | null {
    // SMS, calls, push, WhatsApp and Telegram (#12938).
    if (ServerChannelAlerts.isChannelSubject(subject)) {
      const isFailing: boolean | null = ServerChannelAlerts.isFailing({
        subject: subject,
        answer: answer,
        extendedChannels: clusterSignals?.extendedChannels,
      });

      if (isFailing === null) {
        return null;
      }

      return isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.BackgroundWork) {
      if (!clusterSignals?.backgroundWork) {
        return null;
      }

      return clusterSignals.backgroundWork.isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.ValkeyPressure) {
      if (!clusterSignals?.valkeyPressure) {
        return null;
      }

      return clusterSignals.valkeyPressure.isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.PostgresConnections) {
      if (!clusterSignals?.postgresConnections) {
        return null;
      }

      return clusterSignals.postgresConnections.isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.ClickhouseBackpressure) {
      if (!clusterSignals?.clickhouseBackpressure) {
        return null;
      }

      return clusterSignals.clickhouseBackpressure.isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.Backups) {
      if (!clusterSignals?.backups) {
        return null;
      }

      return clusterSignals.backups.isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    // Told finding by finding (FindingAlerts): nothing to say here.
    if (subject === ServerAlertSubject.HealthFindings) {
      return null;
    }

    if (subject === ServerAlertSubject.CustomChannels) {
      const isFailing: boolean | null = CustomChannelAlerts.isFailing(
        clusterSignals?.customChannels,
      );

      if (isFailing === null) {
        return null;
      }

      return isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    // The server's own Slack and Microsoft Teams apps (#13056).
    const workspaceApp: WorkspaceApp | null =
      WorkspaceAppAlerts.getApp(subject);

    if (workspaceApp) {
      const isFailing: boolean | null = WorkspaceAppAlerts.isFailing(
        workspaceApp,
        clusterSignals?.workspaceApps,
      );

      if (isFailing === null) {
        return null;
      }

      return isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.ClickhouseDisk) {
      if (!clusterSignals?.clickhouseDisk) {
        return null;
      }

      return clusterSignals.clickhouseDisk.isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }
    if (subject === ServerAlertSubject.ProbeWorkRefused) {
      if (!probeWorkRefusals) {
        return null;
      }

      if (ProbeWorkRefusalsUtil.isRefusingNow(probeWorkRefusals)) {
        return ServerAlertCondition.Failing;
      }

      return ProbeWorkRefusalsUtil.isRefusing(probeWorkRefusals)
        ? null
        : ServerAlertCondition.Working;
    }

    // Nothing to say of the global Runners while they were not read (#12963).
    if (subject === ServerAlertSubject.GlobalRunners) {
      if (!clusterSignals?.globalRunners) {
        return null;
      }

      return clusterSignals.globalRunners.isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    // Nothing to say of a global probe that stopped while none reports (#12953).
    if (subject === ServerAlertSubject.GlobalProbesDisconnected) {
      const isFailing: boolean | null = GlobalProbesDisconnectedUtil.isFailing(
        clusterSignals?.globalProbesDisconnected,
      );

      if (isFailing === null) {
        return null;
      }

      return isFailing
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.GlobalProbesBehind) {
      const probes: ServerSendingStatusAnswer["globalProbes"] =
        answer.globalProbes;

      // No global probe, or none reporting: there is nothing behind to say.
      if (!probes || probes.total <= 0 || probes.reporting <= 0) {
        return null;
      }

      if (!globalProbesBehind) {
        return null;
      }

      return globalProbesBehind.length > 0
        ? ServerAlertCondition.Failing
        : ServerAlertCondition.Working;
    }

    if (subject === ServerAlertSubject.GlobalProbes) {
      const probes: ServerSendingStatusAnswer["globalProbes"] =
        answer.globalProbes;

      if (!probes || probes.total <= 0) {
        return null;
      }

      return probes.reporting > 0
        ? ServerAlertCondition.Working
        : ServerAlertCondition.Failing;
    }

    const email: ServerChannelStatus | null =
      ServerSendingStatusUtil.getChannel(answer, ServerSendingChannel.Email);

    if (email?.state === ServerSendingState.Working) {
      return ServerAlertCondition.Working;
    }

    if (email?.state === ServerSendingState.Failing) {
      return ServerAlertCondition.Failing;
    }

    return null;
  }

  /*
   * The channels a message about the thing may go through: those master
   * admins chose, that the server can send through now - never email for
   * email, SMS for SMS or push for push (#12938), and email only to the
   * Admin Notification Email.
   */
  public static getChannels(
    subject: ServerAlertSubject,
    answer: ServerSendingStatusAnswer,
    settings: ServerAlertSettings,
  ): Array<ServerAlertChannel> {
    const chosen: Array<ServerAlertChannel> = [];

    if (settings.isPushOn) {
      chosen.push(ServerAlertChannel.Push);
    }

    if (settings.smsNumber) {
      chosen.push(ServerAlertChannel.SMS);
    }

    if (settings.adminNotificationEmail) {
      chosen.push(ServerAlertChannel.Email);
    }

    /*
     * The alert destinations (#12789), when one may carry the subject: one
     * elsewhere carries every subject, a project on this server none that
     * stops it paging (isServerAlertPagedThroughThisServer).
     */
    if (
      (settings.destinations?.elsewhere || 0) > 0 ||
      ((settings.destinations?.onThisServer || 0) > 0 &&
        !isServerAlertPagedThroughThisServer(subject))
    ) {
      chosen.push(ServerAlertChannel.Destinations);
    }

    /*
     * Last, each master admin's own email (#12787): the job sends through
     * it only when nothing before it took the message - a push that found
     * no device, an SMS refused. Never about email.
     */
    if (
      settings.isMasterAdminsFallbackOn === true &&
      subject !== ServerAlertSubject.Email
    ) {
      chosen.push(ServerAlertChannel.MasterAdmins);
    }

    return chosen.filter((channel: ServerAlertChannel): boolean => {
      // Never the channel the message is about.
      if (
        subject === ServerAlertSubject.Email &&
        channel === ServerAlertChannel.Email
      ) {
        return false;
      }

      const sendingChannel: ServerSendingChannel | null =
        SENDING_CHANNEL_OF[channel];

      // An alert destination goes out over the network (#12789).
      if (sendingChannel === null) {
        return true;
      }

      if (ServerChannelAlerts.getSendingChannel(subject) === sendingChannel) {
        return false;
      }

      const status: ServerChannelStatus | null =
        ServerSendingStatusUtil.getChannel(answer, sendingChannel);

      return Boolean(status && ServerSendingStatusUtil.canSendNow(status));
    });
  }

  /*
   * What to tell now (see the top of this file), and the state with any
   * first look noted.
   */
  public static plan(data: {
    answer: ServerSendingStatusAnswer;
    state: ServerAlertState;
    settings: ServerAlertSettings;
    now: Date;
    // The global probes behind (GlobalProbesBehind); left out: not read.
    globalProbesBehind?: Array<InstallationHealthProbeBehind> | null;
    // The App replicas refusing probe work; left out: not read.
    probeWorkRefusals?: ProbeWorkRefusals | null;
    // Cluster outage signals (Valkey, PostgreSQL, ClickHouse); left out: not read.
    clusterSignals?: ServerAlertClusterSignals | null;
  }): ServerAlertPlan {
    const state: ServerAlertState = { ...data.state };
    const messages: Array<ServerAlertMessage> = [];
    let hasStateChanged: boolean = false;

    for (const subject of SUBJECTS) {
      const condition: ServerAlertCondition | null =
        ServerAlertsUtil.getCondition(
          subject,
          data.answer,
          data.globalProbesBehind,
          data.probeWorkRefusals,
          data.clusterSignals,
        );

      if (!condition) {
        continue;
      }

      let told: ServerAlertSubjectState | undefined = state[subject];

      // The first look notes where it stands, and tells one that fails (#12787).
      if (!told) {
        told = ServerAlertsUtil.getFirstLook(subject, condition);
        state[subject] = told;
        hasStateChanged = true;
      }

      /*
       * A thing told of one by one (#12953): a global probe that stopped
       * since the last message is a change too, and those named that are
       * gone since are kept no more - when none named is back, it is over
       * without a word. Those stopped at the first look are told of, as
       * anything failing then is (getFirstLook).
       */
      const notice: GlobalProbesStoppedNotice | null =
        ServerAlertsUtil.getNotice(subject, told, data.clusterSignals);

      /*
       * Failing still, a day after it was told: told once more (#12788) -
       * unless a global probe stopped since, which is a change (#12953),
       * or a master admin turned scheduled backups off, told once (#13089).
       */
      const isReminder: boolean =
        !notice?.tell &&
        ServerAlertsUtil.isReminderDue(told, condition, data.now) &&
        ServerAlertsUtil.isRemindedDaily(subject, data.clusterSignals);

      if (notice) {
        const kept: ServerAlertSubjectState =
          notice.tell || told.told === condition
            ? {
                ...told,
                ...(told.told === ServerAlertCondition.Failing
                  ? { about: notice.keep }
                  : {}),
              }
            : { told: condition, toldAt: told.toldAt, triedAt: told.triedAt };

        if (!ServerAlertsUtil.isSameState(kept, told)) {
          state[subject] = kept;
          hasStateChanged = true;
        }

        if (!notice.tell && !isReminder) {
          continue;
        }
      } else if (told.told === condition && !isReminder) {
        continue;
      }

      if (!ServerAlertsUtil.isMessageDue(told, condition, data.now)) {
        continue;
      }

      const channels: Array<ServerAlertChannel> = ServerAlertsUtil.getChannels(
        subject,
        data.answer,
        data.settings,
      );

      // No channel can carry it: nothing is sent, and it waits for one.
      if (channels.length === 0) {
        continue;
      }

      messages.push(
        isReminder
          ? {
              subject,
              condition,
              channels,
              isReminder: true,
              since: told.since || told.toldAt || undefined,
              // The global probes still stopped, named again (#12953).
              ...(notice ? { about: notice.keep } : {}),
            }
          : {
              subject,
              condition,
              channels,
              ...(notice?.tell ? { about: notice.tell } : {}),
            },
      );
    }

    return { messages, state, hasStateChanged };
  }

  /*
   * What the first look at a thing notes - a new server, or the first run
   * after an upgrade that brought the thing. Where it stands, as before;
   * but one that is failing already is noted as working, so it is told
   * once, as any change is (#12787): a server that was broken when it was
   * upgraded says so. When nothing can carry it, it waits for a channel,
   * and when nothing took it, it is tried again an hour later. The
   * server's own SMS, calls, push, WhatsApp and Telegram only note it
   * (#12938): a token wrong from the first send is the verified install's
   * to catch (#12847), and Server Setup says it to whoever sets them up.
   */
  public static getFirstLook(
    subject: ServerAlertSubject,
    condition: ServerAlertCondition,
  ): ServerAlertSubjectState {
    const isToldNow: boolean =
      condition === ServerAlertCondition.Failing &&
      !ServerChannelAlerts.isChannelSubject(subject);

    return {
      told: isToldNow ? ServerAlertCondition.Working : condition,
      toldAt: null,
      triedAt: null,
    };
  }

  /*
   * Of a thing told of one by one - the global probes that stopped
   * (#12953) - what to tell now and what to keep, against what was told;
   * null for every other thing, and while it was not read.
   */
  private static getNotice(
    subject: ServerAlertSubject,
    told: ServerAlertSubjectState | undefined,
    clusterSignals: ServerAlertClusterSignals | null | undefined,
  ): GlobalProbesStoppedNotice | null {
    const facts: GlobalProbesDisconnected | null | undefined =
      clusterSignals?.globalProbesDisconnected;

    if (subject !== ServerAlertSubject.GlobalProbesDisconnected || !facts) {
      return null;
    }

    return GlobalProbesDisconnectedUtil.getNotice({
      facts: facts,
      toldFailing: told?.told === ServerAlertCondition.Failing,
      told: told?.about,
    });
  }

  /*
   * Whether two states of a thing say the same, the probes they named and
   * since when it fails (#12788) included.
   */
  private static isSameState(
    a: ServerAlertSubjectState,
    b: ServerAlertSubjectState,
  ): boolean {
    return (
      a.told === b.told &&
      a.toldAt === b.toldAt &&
      a.triedAt === b.triedAt &&
      a.since === b.since &&
      Array.isArray(a.about) === Array.isArray(b.about) &&
      (a.about || []).join(",") === (b.about || []).join(",")
    );
  }

  // Whether an hour has gone by since the thing was last told or tried.
  public static isDue(told: ServerAlertSubjectState, now: Date): boolean {
    const last: number = Math.max(
      told.toldAt ? Date.parse(told.toldAt) : 0,
      told.triedAt ? Date.parse(told.triedAt) : 0,
    );

    return now.getTime() - last >= SERVER_ALERT_MIN_INTERVAL_MS;
  }

  /*
   * Whether a message that the thing is `condition` now can go out (#13065):
   * the all-clear after a message that it stopped - the change, or a
   * reminder - on the next look, which is its first try since; anything
   * else an hour after the thing was last told or tried (isDue). An
   * all-clear that no channel took waits for the hour then, as any message,
   * so it is not tried again on every look.
   */
  public static isMessageDue(
    told: ServerAlertSubjectState,
    condition: ServerAlertCondition,
    now: Date,
  ): boolean {
    return (
      ServerAlertsUtil.isFirstAllClear(told, condition) ||
      ServerAlertsUtil.isDue(told, now)
    );
  }

  /*
   * Whether `condition` is the all-clear of a thing master admins were told
   * stopped, not yet tried since: a thing only noted failing at the first
   * look, which nobody was told of, is not.
   */
  private static isFirstAllClear(
    told: ServerAlertSubjectState,
    condition: ServerAlertCondition,
  ): boolean {
    if (
      condition !== ServerAlertCondition.Working ||
      told.told !== ServerAlertCondition.Failing ||
      !told.toldAt
    ) {
      return false;
    }

    const toldAt: number = Date.parse(told.toldAt);
    const triedAt: number = told.triedAt ? Date.parse(told.triedAt) : NaN;

    return (
      !Number.isNaN(toldAt) && (Number.isNaN(triedAt) || triedAt <= toldAt)
    );
  }

  /*
   * Whether a thing that was told it stopped, and fails still, is told
   * again (#12788): a day after it was last told. Never for one the first
   * look only noted failing - nobody was told of it, so nothing reminds.
   */
  public static isReminderDue(
    told: ServerAlertSubjectState,
    condition: ServerAlertCondition,
    now: Date,
  ): boolean {
    if (
      condition !== ServerAlertCondition.Failing ||
      told.told !== ServerAlertCondition.Failing ||
      !told.toldAt
    ) {
      return false;
    }

    const toldAt: number = Date.parse(told.toldAt);

    return (
      !Number.isNaN(toldAt) &&
      now.getTime() - toldAt >= SERVER_ALERT_REMINDER_MS
    );
  }

  /*
   * Whether a thing that stays stopped is told again a day on (#12788):
   * each is, but scheduled backups a master admin turned off, which are
   * told once (BackupAlerts.isRemindedDaily, #13089).
   */
  private static isRemindedDaily(
    subject: ServerAlertSubject,
    clusterSignals: ServerAlertClusterSignals | null | undefined,
  ): boolean {
    if (subject === ServerAlertSubject.Backups) {
      return BackupAlerts.isRemindedDaily(clusterSignals?.backups);
    }

    return true;
  }

  /*
   * The state once a message was tried: told, when any channel carried it;
   * else only tried, so it is tried again an hour later at the soonest.
   * While it fails, when master admins were first told is kept (#12788).
   */
  public static afterSending(data: {
    state: ServerAlertState;
    message: ServerAlertMessage;
    sentThrough: Array<ServerAlertChannel>;
    now: Date;
  }): ServerAlertState {
    const now: string = data.now.toISOString();
    const previous: ServerAlertSubjectState | undefined =
      data.state[data.message.subject];

    if (data.sentThrough.length === 0) {
      return {
        ...data.state,
        [data.message.subject]: {
          told: previous?.told || data.message.condition,
          toldAt: previous?.toldAt || null,
          triedAt: now,
          // The global probes named before, named later (#12953).
          ...(previous?.about ? { about: previous.about } : {}),
          ...(previous?.since ? { since: previous.since } : {}),
        },
      };
    }

    // Told failing, every global probe named so far (#12953).
    const about: Array<string> | undefined = data.message.about;
    const named: Array<string> | null =
      about && data.message.condition === ServerAlertCondition.Failing
        ? [
            ...(previous?.told === ServerAlertCondition.Failing
              ? (previous.about || []).filter((id: string): boolean => {
                  return !about.includes(id);
                })
              : []),
            ...about,
          ]
        : null;

    // A reminder keeps when it was first told; a thing that stops starts now.
    const since: string | undefined =
      data.message.condition !== ServerAlertCondition.Failing
        ? undefined
        : previous?.told === ServerAlertCondition.Failing
          ? previous.since || previous.toldAt || now
          : now;

    return {
      ...data.state,
      [data.message.subject]: {
        told: data.message.condition,
        toldAt: now,
        triedAt: now,
        ...(named ? { about: named } : {}),
        ...(since ? { since: since } : {}),
      },
    };
  }

  /*
   * The message's words: a title and one sentence, short enough for an
   * SMS. Never the mail server's answer, which can name a recipient: the
   * Admin Dashboard says why, to whoever opens it.
   */
  public static getText(data: {
    message: ServerAlertMessage;
    serverName: string;
    probes: ServerSendingStatusAnswer["globalProbes"];
    // The global probes behind, for that subject's words.
    globalProbesBehind?: Array<InstallationHealthProbeBehind> | null;
    // The App replicas refusing probe work, for that subject's words.
    probeWorkRefusals?: ProbeWorkRefusals | null;
    // Cluster outage signals, for Valkey / PostgreSQL / ClickHouse wording.
    clusterSignals?: ServerAlertClusterSignals | null;
    // When it is said: how long they have refused is counted to it.
    now?: Date | undefined;
    // Where the server stands, for the words of SMS, calls and push (#12938).
    answer?: ServerSendingStatusAnswer | undefined;
  }): { title: string; body: string } {
    const server: string = data.serverName;

    // Still failing, a day on (#12788): the change's words, said again.
    if (data.message.isReminder) {
      return ServerAlertsUtil.getReminderText({
        text: ServerAlertsUtil.getText({
          ...data,
          message: { ...data.message, isReminder: false },
        }),
        since: data.message.since,
        now: data.now || new Date(),
      });
    }

    // SMS, calls, push, WhatsApp and Telegram (#12938).
    if (ServerChannelAlerts.isChannelSubject(data.message.subject)) {
      return ServerChannelAlerts.getText({
        subject: data.message.subject,
        isFailing: data.message.condition === ServerAlertCondition.Failing,
        server: server,
        answer: data.answer || { channels: [], globalProbes: data.probes },
        extendedChannels: data.clusterSignals?.extendedChannels,
        now: data.now || new Date(),
      });
    }

    if (data.message.subject === ServerAlertSubject.BackgroundWork) {
      return ServerAlertsUtil.getBackgroundWorkText({
        condition: data.message.condition,
        server: server,
        signal: data.clusterSignals?.backgroundWork || null,
      });
    }

    if (data.message.subject === ServerAlertSubject.ValkeyPressure) {
      return ServerAlertsUtil.getValkeyPressureText({
        condition: data.message.condition,
        server: server,
        signal: data.clusterSignals?.valkeyPressure || null,
      });
    }

    if (data.message.subject === ServerAlertSubject.PostgresConnections) {
      return ServerAlertsUtil.getPostgresConnectionsText({
        condition: data.message.condition,
        server: server,
        signal: data.clusterSignals?.postgresConnections || null,
      });
    }

    if (data.message.subject === ServerAlertSubject.ClickhouseBackpressure) {
      return data.message.condition === ServerAlertCondition.Failing
        ? {
            title: `ClickHouse on ${server} is refusing telemetry inserts`,
            body: `ClickHouse on ${server} is under insert backpressure and telemetry ingestion is paused. ${BEHIND_SEE_WHY}`,
          }
        : {
            title: `ClickHouse on ${server} is accepting telemetry inserts again`,
            body: `ClickHouse on ${server} is accepting telemetry inserts again and ingestion has resumed.`,
          };
    }

    if (data.message.subject === ServerAlertSubject.Backups) {
      return BackupAlerts.getText({
        isFailing: data.message.condition === ServerAlertCondition.Failing,
        server: server,
        signal: data.clusterSignals?.backups || null,
        now: data.now || new Date(),
      });
    }

    /*
     * Said finding by finding, in OneUptime Health's words
     * (FindingAlertsUtil.getText): these stand in only for a message that
     * names none.
     */
    if (data.message.subject === ServerAlertSubject.HealthFindings) {
      return data.message.condition === ServerAlertCondition.Failing
        ? {
            title: `To fix on ${server}`,
            body: `OneUptime Health finds something to fix on ${server}. ${BEHIND_SEE_WHY}`,
          }
        : {
            title: `No longer to fix on ${server}`,
            body: `OneUptime Health no longer finds what it told of on ${server}.`,
          };
    }

    if (data.message.subject === ServerAlertSubject.CustomChannels) {
      return CustomChannelAlerts.getText({
        isFailing: data.message.condition === ServerAlertCondition.Failing,
        server: server,
        signal: data.clusterSignals?.customChannels || null,
      });
    }

    // The server's own Slack and Microsoft Teams apps (#13056).
    const workspaceApp: WorkspaceApp | null = WorkspaceAppAlerts.getApp(
      data.message.subject,
    );

    if (workspaceApp) {
      return WorkspaceAppAlerts.getText({
        app: workspaceApp,
        isFailing: data.message.condition === ServerAlertCondition.Failing,
        server: server,
        signal: data.clusterSignals?.workspaceApps || null,
      });
    }

    if (data.message.subject === ServerAlertSubject.ClickhouseDisk) {
      return ServerAlertsUtil.getClickhouseDiskText({
        condition: data.message.condition,
        server: server,
        signal: data.clusterSignals?.clickhouseDisk || null,
      });
    }

    if (data.message.subject === ServerAlertSubject.ProbeWorkRefused) {
      return ServerAlertsUtil.getWorkRefusedText({
        condition: data.message.condition,
        server: server,
        refusals: data.probeWorkRefusals || null,
        now: data.now || new Date(),
      });
    }

    if (data.message.subject === ServerAlertSubject.GlobalRunners) {
      return GlobalRunnerHeartbeatsUtil.getOutageText({
        isFailing: data.message.condition === ServerAlertCondition.Failing,
        server: server,
        outage: data.clusterSignals?.globalRunners || null,
      });
    }

    if (data.message.subject === ServerAlertSubject.GlobalProbesDisconnected) {
      return GlobalProbesDisconnectedUtil.getOutageText({
        isFailing: data.message.condition === ServerAlertCondition.Failing,
        server: server,
        facts: data.clusterSignals?.globalProbesDisconnected || null,
        about: data.message.about || [],
        now: data.now || new Date(),
      });
    }

    if (data.message.subject === ServerAlertSubject.GlobalProbesBehind) {
      return ServerAlertsUtil.getBehindText({
        condition: data.message.condition,
        server: server,
        probes: data.probes,
        behind: data.globalProbesBehind || [],
      });
    }

    if (data.message.subject === ServerAlertSubject.Email) {
      return data.message.condition === ServerAlertCondition.Failing
        ? {
            title: `Email from ${server} stopped working`,
            body: `Email from ${server} stopped working: nobody gets email from it until it is fixed. See why in the Admin Dashboard, under Settings > Emails.`,
          }
        : {
            title: `Email from ${server} works again`,
            body: `Email from ${server} works again.`,
          };
    }

    const total: number = data.probes?.total || 0;
    const reporting: number = data.probes?.reporting || 0;

    return data.message.condition === ServerAlertCondition.Failing
      ? {
          title: `No global probe of ${server} is reporting`,
          body: `No global probe of ${server} is reporting, so the monitors they check are not checked. See them in the Admin Dashboard, under Settings > Global Probes.`,
        }
      : {
          title: `Global probes of ${server} report again`,
          body: `Global probes of ${server} report again: ${reporting} of ${total}.`,
        };
  }

  /*
   * A reminder's words (#12788): the change's own, after how long it has
   * failed since master admins were first told - how long, never since
   * what time (see forHowLong) - in the title, and in the body, which an
   * SMS carries alone.
   */
  public static getReminderText(data: {
    text: { title: string; body: string };
    since: string | null | undefined;
    now: Date;
  }): { title: string; body: string } {
    const since: number = data.since ? Date.parse(data.since) : NaN;
    const still: string = Number.isNaN(since)
      ? "Still"
      : `Still, after ${forHowLong(data.now.getTime() - since)}`;

    return {
      title: `${still}: ${data.text.title}`,
      body: `${still}: ${data.text.body}`,
    };
  }

  /*
   * Background work's words: the queues no server works and what waits
   * with them, by the most important of them; else how late the scheduled
   * jobs are.
   */
  private static getBackgroundWorkText(data: {
    condition: ServerAlertCondition;
    server: string;
    signal: ServerAlertBackgroundWorkSignal | null;
  }): { title: string; body: string } {
    const server: string = data.server;

    if (data.condition !== ServerAlertCondition.Failing) {
      return {
        title: `Background work on ${server} runs again`,
        body: `A server takes jobs from every queue of ${server} again, and its scheduled jobs run on time.`,
      };
    }

    const withoutWorkers: Array<string> = data.signal?.withoutWorkers || [];
    const overdue: { name: string; count: number } | null =
      data.signal?.overdue || null;

    if (withoutWorkers.length === 0 && overdue) {
      return {
        title: `Background work on ${server} is late`,
        body: `${overdue.count} scheduled ${overdue.count === 1 ? "job" : "jobs"} of the ${overdue.name} queue ${overdue.count === 1 ? "is" : "are"} more than five minutes late. ${BEHIND_SEE_WHY}`,
      };
    }

    const waiting: string = withoutWorkers.includes(PAGING_QUEUE)
      ? "on-call paging and escalations wait"
      : withoutWorkers.includes(NOTIFICATIONS_QUEUE)
        ? "subscriber notifications wait"
        : "their jobs wait";

    return {
      title: `Background work on ${server} stopped`,
      body:
        withoutWorkers.length > 0
          ? `No server takes jobs from ${withoutWorkers.join(", ")}, so ${waiting}. ${BEHIND_SEE_WHY}`
          : `No server takes OneUptime's background jobs, so on-call paging and notifications wait. ${BEHIND_SEE_WHY}`,
    };
  }

  private static getValkeyPressureText(data: {
    condition: ServerAlertCondition;
    server: string;
    signal: ServerAlertValkeySignal | null;
  }): { title: string; body: string } {
    const server: string = data.server;

    if (data.condition !== ServerAlertCondition.Failing) {
      return {
        title: `Valkey on ${server} is healthy again`,
        body: `Valkey on ${server} is back within its memory limit with noeviction configured.`,
      };
    }

    const instance: string = data.signal?.instance || "Valkey";
    const reason: string | undefined = data.signal?.reason;

    return {
      title: `${instance} on ${server} is under pressure`,
      body: reason
        ? `${instance} on ${server} is under pressure (${reason}), risking lost locks, counts and cached data. ${BEHIND_SEE_WHY}`
        : `${instance} on ${server} is under memory or eviction pressure, risking lost locks, counts and cached data. ${BEHIND_SEE_WHY}`,
    };
  }

  private static getPostgresConnectionsText(data: {
    condition: ServerAlertCondition;
    server: string;
    signal: ServerAlertPostgresConnectionsSignal | null;
  }): { title: string; body: string } {
    const server: string = data.server;

    if (data.condition !== ServerAlertCondition.Failing) {
      return {
        title: `PostgreSQL connections on ${server} are healthy again`,
        body: `PostgreSQL connection usage on ${server} is back within safe limits.`,
      };
    }

    const active: number | undefined = data.signal?.activeConnections;
    const max: number | undefined = data.signal?.maxConnections;
    const percent: number | undefined = data.signal?.utilizationPercent;

    return {
      title: `PostgreSQL connections on ${server} are nearly full`,
      body:
        active !== undefined && max !== undefined && percent !== undefined
          ? `PostgreSQL on ${server} is using ${active} of ${max} connections (${percent}%), and new queries may fail. ${BEHIND_SEE_WHY}`
          : `PostgreSQL on ${server} is near its max_connections limit, and new queries may fail. ${BEHIND_SEE_WHY}`,
    };
  }

  /*
   * ClickHouse's disk (#12783): how full its fullest disk is, and what a
   * full one does. A share is rounded down, as Health > Capacity says it.
   */
  private static getClickhouseDiskText(data: {
    condition: ServerAlertCondition;
    server: string;
    signal: ServerAlertClickhouseDiskSignal | null;
  }): { title: string; body: string } {
    const server: string = data.server;
    const signal: ServerAlertClickhouseDiskSignal | null = data.signal;
    const disk: string = signal
      ? `ClickHouse's disk ${signal.diskName} on ${signal.host}`
      : `ClickHouse's disk on ${server}`;

    if (data.condition !== ServerAlertCondition.Failing) {
      return {
        title: `ClickHouse's disk on ${server} has room again`,
        body: signal
          ? `${disk} is ${Math.floor(signal.percent)}% full, no longer almost full.`
          : `${disk} is no longer almost full.`,
      };
    }

    return {
      title: `ClickHouse's disk on ${server} is almost full`,
      body: signal
        ? `${disk} is ${Math.floor(signal.percent)}% full. Once it is full, ClickHouse stops saving telemetry. ${BEHIND_SEE_WHY}`
        : `${disk} is almost full. Once it is full, ClickHouse stops saving telemetry. ${BEHIND_SEE_WHY}`,
    };
  }

  /*
   * The App replicas that refuse the probes their work: which (the first
   * REFUSING_REPLICAS_NAMED by name, the rest counted), for how long (see
   * forHowLong), and how many probes they refused; or that they hand it
   * out again.
   */
  private static getWorkRefusedText(data: {
    condition: ServerAlertCondition;
    server: string;
    refusals: ProbeWorkRefusals | null;
    now: Date;
  }): { title: string; body: string } {
    const server: string = data.server;

    if (data.condition !== ServerAlertCondition.Failing) {
      return {
        title: `App replicas of ${server} hand probes their work again`,
        body: `App replicas of ${server} hand probes their work again: none answers most probe requests busy.`,
      };
    }

    const refusing: Array<ProbeWorkRefusal> =
      ProbeWorkRefusalsUtil.getRefusingNow(data.refusals);
    const since: Date | null = ProbeWorkRefusalsUtil.getSince(refusing);
    const when: string = since
      ? ` for ${forHowLong(data.now.getTime() - since.getTime())}`
      : "";
    const probes: number = ProbeWorkRefusalsUtil.getProbeCount(refusing);
    const probesWords: string = `${probes} ${probes === 1 ? "probe" : "probes"}`;
    const lost: string = `their monitors are checked late, or not at all. ${BEHIND_SEE_WHY}`;

    if (refusing.length <= 1) {
      const name: string = refusing[0]?.replica || "";
      const replica: string = name ? `App replica ${name}` : "An App replica";

      return {
        title: `An App replica of ${server} is not handing probes their work`,
        body:
          probes > 0
            ? `${replica} of ${server} has answered most probe requests for work busy${when}, refusing ${probesWords} their work: ${lost}`
            : `${replica} of ${server} has answered most probe requests for work busy${when}, so ${lost}`,
      };
    }

    const named: Array<string> = refusing
      .slice(0, REFUSING_REPLICAS_NAMED)
      .map((replica: ProbeWorkRefusal): string => {
        return replica.replica;
      });
    const more: number = refusing.length - named.length;
    const names: string =
      more > 0
        ? `${named.join(", ")} and ${more} more`
        : `${named.slice(0, -1).join(", ")} and ${named[named.length - 1]}`;

    return {
      title: `${refusing.length} App replicas of ${server} are not handing probes their work`,
      body:
        probes > 0
          ? `${refusing.length} App replicas of ${server} have answered most probe requests for work busy${when}: ${names}. They refused at least ${probesWords} their work: ${lost}`
          : `${refusing.length} App replicas of ${server} have answered most probe requests for work busy${when}: ${names}. So ${lost}`,
    };
  }

  /*
   * A global probe behind, by name, and on what; or that they keep up
   * again - with, while some do not report, how many, since a probe that
   * stopped reporting is not one that caught up.
   */
  private static getBehindText(data: {
    condition: ServerAlertCondition;
    server: string;
    probes: ServerSendingStatusAnswer["globalProbes"];
    behind: Array<InstallationHealthProbeBehind>;
  }): { title: string; body: string } {
    const server: string = data.server;

    if (data.condition !== ServerAlertCondition.Failing) {
      const total: number = data.probes?.total || 0;
      const silent: number = Math.max(0, total - (data.probes?.reporting || 0));

      return {
        title: `Global probes of ${server} keep up again`,
        body:
          silent > 0
            ? `Global probes of ${server} keep up again: none that reports is behind. ${silent} of ${total} ${silent === 1 ? "does" : "do"} not report.`
            : `Global probes of ${server} keep up again: none is behind.`,
      };
    }

    // Each probe once, with what it is behind on, in the order read.
    const byProbe: Map<string, { name: string; work: Set<ProbeBehindWork> }> =
      new Map<string, { name: string; work: Set<ProbeBehindWork> }>();

    for (const entry of data.behind) {
      const probe: { name: string; work: Set<ProbeBehindWork> } = byProbe.get(
        entry.id,
      ) || { name: entry.name.trim() || "A global probe", work: new Set() };

      probe.work.add(entry.work || ProbeBehindWork.MonitorChecks);
      byProbe.set(entry.id, probe);
    }

    const probes: Array<{ name: string; work: Set<ProbeBehindWork> }> =
      Array.from(byProbe.values());

    if (probes.length !== 1) {
      const names: string = probes
        .map((probe: { name: string }): string => {
          return probe.name;
        })
        .join(", ");

      return {
        title: `${probes.length} global probes of ${server} are behind`,
        body: `${probes.length} global probes of ${server} are behind: ${names}. What they check is checked less often than set. ${BEHIND_SEE_WHY}`,
      };
    }

    const probe: { name: string; work: Set<ProbeBehindWork> } = probes[0]!;
    const isBehindOnMonitors: boolean = probe.work.has(
      ProbeBehindWork.MonitorChecks,
    );
    const isBehindOnDevices: boolean = probe.work.has(
      ProbeBehindWork.DevicePolls,
    );

    const what: string =
      isBehindOnMonitors && isBehindOnDevices
        ? "its monitors and devices are checked less often than set"
        : isBehindOnDevices
          ? "its network devices are polled less often than set"
          : "its monitors are checked less often than set";

    return {
      title: `Global probe ${probe.name} of ${server} is behind`,
      body: `Global probe ${probe.name} of ${server} is behind: ${what}. ${BEHIND_SEE_WHY}`,
    };
  }
}
