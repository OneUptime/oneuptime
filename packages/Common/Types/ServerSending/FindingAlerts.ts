import {
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "../InstallationHealth/InstallationHealthHistory";
import { JSONObject } from "../JSON";
import ServerAlertsUtil, {
  SERVER_ALERT_REMINDER_MS,
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertMessage,
  ServerAlertSettings,
  ServerAlertSubject,
} from "./ServerAlerts";
import { SERVER_ALERT_SEE_WHY } from "./ServerAlertSeeWhy";
import { forHowLong } from "./ServerChannelAlerts";
import { ServerSendingStatusAnswer } from "./ServerSendingStatus";

/*
 * TELLING MASTER ADMINS WHEN ONEUPTIME HEALTH FINDS SOMETHING TO FIX, AND
 * WHEN IT IS OVER (#12788).
 *
 * OneUptime Health lists what needs fixing - a datastore it cannot reach, a
 * migration that failed, a certificate that expired, a ClickHouse table
 * with too many parts - but only to whoever opens it, and Outage
 * Notifications told of a handful of things of their own. The Workers keep
 * the record of every finding, period by period (InstallationHealthHistory,
 * #12786), so the job that tells master admins (Workers/Jobs/ServerAlerts)
 * reads it too, and tells each fix-level finding, by its key, under the
 * rules every outage notification keeps:
 *
 *   - once it opens, after FINDING_ALERT_MIN_CHECKS checks saw it, so one
 *     that comes and goes within a check is not told;
 *   - once a day (FINDING_ALERT_REMINDER_MS) while it stays something to
 *     fix;
 *   - once it clears - its period closes - with how long it lasted, counted
 *     from the first period told of: one that cleared and came back before
 *     that was told is one finding, told once;
 *   - at most one message about a finding an hour (ServerAlertsUtil.isDue),
 *     but that it cleared, which goes out on the next look after the
 *     message that it needs fixing (ServerAlertsUtil.isMessageDue, #13065),
 *     through the channels master admins chose that can send now
 *     (getChannels), and when none takes it, tried again an hour later.
 *
 * What a subject of its own tells (FINDING_KINDS_TOLD_ELSEWHERE) - the
 * server's channels, its Slack and Microsoft Teams apps, its probes and
 * global Runners, its background work, Valkey's memory, PostgreSQL's
 * connections, ClickHouse's backpressure and disk, its backups - is never
 * told again here, so one condition is one
 * message to each destination; and what an email of the Workers' own
 * already told every master admin - a queue behind, the certificate people
 * get, ClickHouse's disk filling - is not emailed to them again (the job
 * reads CapacityEmailCoverage). Nor is a finding the record has not seen
 * lately: while the record stops, nothing is known of what it holds.
 *
 * Findings that open, stay or clear at once are told together, one
 * message a change. What was told is kept beside the subjects', under
 * serverAlertState's FINDING_ALERTS_STATE_KEY, finding by finding, and
 * forgotten a week after one cleared.
 *
 * Pure: the job and its tests read the same rules.
 */

// Checks that must see a finding before it is told.
export const FINDING_ALERT_MIN_CHECKS: number = 2;

/*
 * How long a fix-level finding stays open before master admins are told
 * again: as long as a subject that fails still (#12788), one rule for both.
 */
export const FINDING_ALERT_REMINDER_MS: number = SERVER_ALERT_REMINDER_MS;

/*
 * A finding the record last saw longer ago than this is not told of, nor
 * reminded: the record has stopped (no Workers take the queues), and what
 * it holds may no longer be so. Three checks missed in a row, as the record
 * draws a gap (INSTALLATION_HEALTH_HISTORY_GAP_IN_MINUTES), and one more.
 */
export const FINDING_ALERT_SEEN_WITHIN_MS: number = 20 * 60 * 1000;

// What was told of a finding that cleared is forgotten after this long.
export const FINDING_ALERT_FORGET_AFTER_MS: number = 7 * 24 * 60 * 60 * 1000;

// The findings told in one message by name; the rest are counted.
const FINDINGS_NAMED: number = 3;

// The key serverAlertState keeps what was told of each finding under.
export const FINDING_ALERTS_STATE_KEY: string = "findings";

// The server setup checklist's steps: "setup-email", "setup-backups".
const SETUP_FINDING_PREFIX: string = "setup-";

/*
 * The kinds of finding a subject of its own tells (ServerAlerts), or that
 * are of no use to tell. Every step of the server setup checklist
 * ("setup-...") is one too: email, SMS, calls and push (their subjects),
 * the global probes, backups, and steps that are not outages.
 */
export const FINDING_KINDS_TOLD_ELSEWHERE: ReadonlyArray<string> = [
  // WhatsApp and Telegram (ServerAlertSubject.WhatsApp, Telegram).
  InstallationHealthFindingId.ExtendedSendingChannelFailing,
  // ServerAlertSubject.CustomChannels.
  InstallationHealthFindingId.CustomChannelFailing,
  // ServerAlertSubject.SlackApp and MicrosoftTeamsApp (#13056).
  InstallationHealthFindingId.WorkspaceAppFailing,
  // ServerAlertSubject.GlobalProbesBehind.
  InstallationHealthFindingId.GlobalProbeBehind,
  InstallationHealthFindingId.GlobalProbeDevicesBehind,
  // ServerAlertSubject.GlobalProbesDisconnected (#12953).
  InstallationHealthFindingId.GlobalProbeDisconnected,
  // ServerAlertSubject.GlobalRunners (#12963).
  InstallationHealthFindingId.GlobalRunnerSilent,
  // ServerAlertSubject.ProbeWorkRefused.
  InstallationHealthFindingId.ProbeWorkRefused,
  // ServerAlertSubject.BackgroundWork.
  InstallationHealthFindingId.NoQueueWorkers,
  InstallationHealthFindingId.ScheduledJobsOverdue,
  // ServerAlertSubject.ValkeyPressure.
  InstallationHealthFindingId.ValkeyMemory,
  InstallationHealthFindingId.ValkeyEvictionPolicy,
  InstallationHealthFindingId.ValkeyEvictions,
  // ServerAlertSubject.PostgresConnections.
  InstallationHealthFindingId.PostgresConnections,
  // ServerAlertSubject.ClickhouseBackpressure.
  InstallationHealthFindingId.ClickhouseInsertBackpressure,
  // ServerAlertSubject.ClickhouseDisk (#12783): its Fix is the subject's line.
  InstallationHealthFindingId.ClickhouseDisk,
  // Whom these reach: nothing to tell through them.
  InstallationHealthFindingId.OutageNotificationsReachNobody,
];

export enum FindingAlertChange {
  // Fix-level findings that opened.
  Opened = "opened",
  // Open still, a day after they were last told.
  StillOpen = "stillOpen",
  // Gone: their periods closed.
  Cleared = "cleared",
}

// What was last told of one finding.
export interface FindingAlertFindingState {
  /*
   * Failing: that it needs fixing. Working: that it no longer does - or,
   * with no toldAt, nothing yet: it was tried, and no channel took it.
   */
  told: ServerAlertCondition;
  // The period told of, by when it opened: a later period is told anew.
  openedAt: string;
  // When what was told began, for how long it lasted.
  since: string;
  toldAt: string | null;
  triedAt: string | null;
}

export type FindingAlertState = Record<string, FindingAlertFindingState>;

// One finding a message tells of.
export interface FindingAlertItem {
  findingKey: string;
  // Its kind (InstallationHealthHistoryPeriod.kind): "queue-backlog".
  kind: string;
  title: string;
  // What is wrong, in OneUptime Health's words.
  sentence: string;
  openedAt: string;
  since: string;
  // When it cleared; null while it is open.
  clearedAt: string | null;
  /*
   * What an alert destination is sent of it (#12789): the finding's ID,
   * its level, what to do, the Admin Dashboard page it is fixed on and
   * its guide. Left out of an item read before they were kept.
   */
  findingId?: string | undefined;
  level?: InstallationHealthLevel | undefined;
  fix?: string | undefined;
  adminPath?: string | null | undefined;
  guidePath?: string | null | undefined;
}

export interface FindingAlertMessage {
  change: FindingAlertChange;
  items: Array<FindingAlertItem>;
  channels: Array<ServerAlertChannel>;
}

export interface FindingAlertPlan {
  messages: Array<FindingAlertMessage>;
  // The state with what was forgotten or moved; written only when it changed.
  state: FindingAlertState;
  hasStateChanged: boolean;
}

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && !Number.isNaN(Date.parse(value))
    ? value
    : null;
};

const timeOf: (value: string | null | undefined) => number = (
  value: string | null | undefined,
): number => {
  const time: number = value ? Date.parse(value) : NaN;

  return Number.isNaN(time) ? 0 : time;
};

// "PostgreSQL, TLS certificate and 2 more", each name once.
const getNames: (items: Array<FindingAlertItem>) => string = (
  items: Array<FindingAlertItem>,
): string => {
  const names: Array<string> = Array.from(
    new Set(
      items.map((item: FindingAlertItem): string => {
        return item.title;
      }),
    ),
  );
  const named: Array<string> = names.slice(0, FINDINGS_NAMED);
  const more: number = names.length - named.length;

  if (more > 0) {
    return `${named.join(", ")} and ${more} more`;
  }

  return named.length > 1
    ? `${named.slice(0, -1).join(", ")} and ${named[named.length - 1]}`
    : named[0] || "";
};

// The job puts OneUptime Health's address in its place (#12790).
const SEE_WHY: string = SERVER_ALERT_SEE_WHY;

export default class FindingAlertsUtil {
  /*
   * Whether a finding is told of here: something to fix at its worst, and
   * neither a step of the server setup checklist nor a kind a subject of
   * its own tells.
   */
  public static isToldOf(period: {
    findingKey: string;
    kind: string;
    level: InstallationHealthLevel;
  }): boolean {
    if (period.level !== InstallationHealthLevel.Fix) {
      return false;
    }

    if (period.findingKey.startsWith(SETUP_FINDING_PREFIX)) {
      return false;
    }

    return !FINDING_KINDS_TOLD_ELSEWHERE.includes(period.kind);
  }

  /*
   * What is kept, read strictly: a finding whose state cannot be read is
   * as if nothing had been told of it.
   */
  public static readState(value: unknown): FindingAlertState {
    const state: FindingAlertState = {};

    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return state;
    }

    for (const [findingKey, entry] of Object.entries(
      value as Record<string, unknown>,
    )) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const json: Record<string, unknown> = entry as Record<string, unknown>;
      const told: unknown = json["told"];
      const openedAt: string | null = readTime(json["openedAt"]);

      if (
        !Object.values(ServerAlertCondition).includes(
          told as ServerAlertCondition,
        ) ||
        !openedAt
      ) {
        continue;
      }

      state[findingKey] = {
        told: told as ServerAlertCondition,
        openedAt: openedAt,
        since: readTime(json["since"]) || openedAt,
        toldAt: readTime(json["toldAt"]),
        triedAt: readTime(json["triedAt"]),
      };
    }

    return state;
  }

  public static toJSON(state: FindingAlertState): JSONObject {
    return JSON.parse(JSON.stringify(state)) as JSONObject;
  }

  /*
   * What to tell now (see the top of this file), from the record's periods
   * - every one open, and those that closed lately, newest first, as
   * InstanceHealthFindingPeriodService.readPeriods reads them - and what
   * was told.
   */
  public static plan(data: {
    periods: Array<InstallationHealthHistoryPeriod>;
    state: FindingAlertState;
    answer: ServerSendingStatusAnswer;
    settings: ServerAlertSettings;
    now: Date;
  }): FindingAlertPlan {
    const state: FindingAlertState = { ...data.state };
    const now: number = data.now.getTime();
    let hasStateChanged: boolean = false;

    // Each finding's newest open period, and its closed ones, newest first.
    const open: Map<string, InstallationHealthHistoryPeriod> = new Map();
    const closed: Map<
      string,
      Array<InstallationHealthHistoryPeriod>
    > = new Map();

    for (const period of data.periods) {
      if (!FindingAlertsUtil.isToldOf(period)) {
        continue;
      }

      if (!period.closedAt) {
        if (!open.has(period.findingKey)) {
          open.set(period.findingKey, period);
        }

        continue;
      }

      closed.set(period.findingKey, [
        ...(closed.get(period.findingKey) || []),
        period,
      ]);
    }

    const opened: Array<FindingAlertItem> = [];
    const stillOpen: Array<FindingAlertItem> = [];
    const cleared: Array<FindingAlertItem> = [];

    for (const [findingKey, period] of open) {
      // Not seen lately: the record stopped, and nothing is known of it now.
      if (now - timeOf(period.lastSeenAt) > FINDING_ALERT_SEEN_WITHIN_MS) {
        continue;
      }

      const told: FindingAlertFindingState | undefined = state[findingKey];

      if (told && told.told === ServerAlertCondition.Failing) {
        // It cleared and came back before that was told: still the one told of.
        if (told.openedAt !== period.openedAt) {
          state[findingKey] = { ...told, openedAt: period.openedAt };
          hasStateChanged = true;
        }

        if (
          period.lastLevel === InstallationHealthLevel.Fix &&
          now - timeOf(told.toldAt) >= FINDING_ALERT_REMINDER_MS &&
          ServerAlertsUtil.isDue(told, data.now)
        ) {
          stillOpen.push(
            FindingAlertsUtil.toItem({ period: period, since: told.since }),
          );
        }

        continue;
      }

      if (
        period.lastLevel !== InstallationHealthLevel.Fix ||
        period.checkCount < FINDING_ALERT_MIN_CHECKS
      ) {
        continue;
      }

      // Told it cleared, or tried, within the hour: it waits for the hour.
      if (told && !ServerAlertsUtil.isDue(told, data.now)) {
        continue;
      }

      opened.push(
        FindingAlertsUtil.toItem({ period: period, since: period.openedAt }),
      );
    }

    for (const [findingKey, told] of Object.entries(state)) {
      if (told.told !== ServerAlertCondition.Failing || open.has(findingKey)) {
        continue;
      }

      const periods: Array<InstallationHealthHistoryPeriod> =
        closed.get(findingKey) || [];
      const period: InstallationHealthHistoryPeriod | undefined =
        periods.find((candidate: InstallationHealthHistoryPeriod): boolean => {
          return candidate.openedAt === told.openedAt;
        }) || periods[0];

      /*
       * Nothing is known of it any more: its period closed before what is
       * read, or it is no longer a finding told of here. Forgotten, untold.
       */
      if (!period) {
        delete state[findingKey];
        hasStateChanged = true;
        continue;
      }

      // On the next look after it was told, so its alerts close (#13065).
      if (
        !ServerAlertsUtil.isMessageDue(
          told,
          ServerAlertCondition.Working,
          data.now,
        )
      ) {
        continue;
      }

      cleared.push(
        FindingAlertsUtil.toItem({
          period: period,
          since: told.since,
          clearedAt: period.closedAt,
        }),
      );
    }

    // What cleared, or was only tried, long ago is forgotten.
    for (const [findingKey, told] of Object.entries(state)) {
      if (
        told.told === ServerAlertCondition.Working &&
        !open.has(findingKey) &&
        now - Math.max(timeOf(told.toldAt), timeOf(told.triedAt)) >
          FINDING_ALERT_FORGET_AFTER_MS
      ) {
        delete state[findingKey];
        hasStateChanged = true;
      }
    }

    const channels: Array<ServerAlertChannel> = ServerAlertsUtil.getChannels(
      ServerAlertSubject.HealthFindings,
      data.answer,
      data.settings,
    );
    const messages: Array<FindingAlertMessage> = [];

    // No channel can carry them: nothing is sent, and they wait for one.
    if (channels.length > 0) {
      for (const [change, items] of [
        [FindingAlertChange.Opened, opened],
        [FindingAlertChange.StillOpen, stillOpen],
        [FindingAlertChange.Cleared, cleared],
      ] as Array<[FindingAlertChange, Array<FindingAlertItem>]>) {
        if (items.length > 0) {
          messages.push({ change: change, items: items, channels: channels });
        }
      }
    }

    return { messages, state, hasStateChanged };
  }

  /*
   * The state once a message was tried: told, when any channel carried
   * it; else only tried, so it is tried again an hour later at the
   * soonest.
   */
  public static afterSending(data: {
    state: FindingAlertState;
    message: FindingAlertMessage;
    sentThrough: Array<ServerAlertChannel>;
    now: Date;
  }): FindingAlertState {
    const state: FindingAlertState = { ...data.state };
    const now: string = data.now.toISOString();
    const isTold: boolean = data.sentThrough.length > 0;

    for (const item of data.message.items) {
      const previous: FindingAlertFindingState | undefined =
        state[item.findingKey];

      if (!isTold) {
        state[item.findingKey] = previous
          ? { ...previous, triedAt: now }
          : {
              told: ServerAlertCondition.Working,
              openedAt: item.openedAt,
              since: item.since,
              toldAt: null,
              triedAt: now,
            };
        continue;
      }

      state[item.findingKey] = {
        told:
          data.message.change === FindingAlertChange.Cleared
            ? ServerAlertCondition.Working
            : ServerAlertCondition.Failing,
        openedAt: item.openedAt,
        since: item.since,
        toldAt: now,
        triedAt: now,
      };
    }

    return state;
  }

  // The message as the job's channels send one (ServerAlertSubject.HealthFindings).
  public static toServerAlertMessage(
    message: FindingAlertMessage,
  ): ServerAlertMessage {
    return {
      subject: ServerAlertSubject.HealthFindings,
      condition:
        message.change === FindingAlertChange.Cleared
          ? ServerAlertCondition.Working
          : ServerAlertCondition.Failing,
      channels: message.channels,
    };
  }

  /*
   * The message's words: a title and a body short enough for an SMS where
   * it can be. One finding is said in OneUptime Health's own sentence;
   * several by name. How long, never since what time (see forHowLong).
   */
  public static getText(data: {
    message: FindingAlertMessage;
    serverName: string;
    now: Date;
  }): { title: string; body: string } {
    const server: string = data.serverName;
    const items: Array<FindingAlertItem> = data.message.items;
    const first: FindingAlertItem | undefined = items[0];
    const isOne: boolean = items.length === 1 && Boolean(first);

    if (data.message.change === FindingAlertChange.Cleared) {
      if (isOne && first) {
        return {
          title: `No longer to fix on ${server}: ${first.title}`,
          body: `On ${server}, OneUptime Health no longer finds this: ${first.title}. It lasted ${FindingAlertsUtil.lasted(first, data.now)}.`,
        };
      }

      const lasted: string = items
        .slice(0, FINDINGS_NAMED)
        .map((item: FindingAlertItem): string => {
          return `${item.title} (${FindingAlertsUtil.lasted(item, data.now)})`;
        })
        .join(", ");
      const more: number = items.length - FINDINGS_NAMED;

      return {
        title: `${items.length} things no longer to fix on ${server}`,
        body: `On ${server}, OneUptime Health no longer finds these: ${lasted}${more > 0 ? ` and ${more} more` : ""}.`,
      };
    }

    if (data.message.change === FindingAlertChange.StillOpen) {
      if (isOne && first) {
        return {
          title: `Still to fix on ${server}: ${first.title}`,
          body: `On ${server}, for ${FindingAlertsUtil.lasted(first, data.now)}: ${first.sentence} ${SEE_WHY}`,
        };
      }

      return {
        title: `${items.length} things still to fix on ${server}`,
        body: `On ${server}, ${items.length} things have needed fixing for a day or more: ${getNames(items)}. ${SEE_WHY}`,
      };
    }

    if (isOne && first) {
      return {
        title: `To fix on ${server}: ${first.title}`,
        body: `On ${server}: ${first.sentence} ${SEE_WHY}`,
      };
    }

    return {
      title: `${items.length} things to fix on ${server}`,
      body: `On ${server}, ${items.length} things need fixing: ${getNames(items)}. ${SEE_WHY}`,
    };
  }

  // How long a finding lasted: to when it cleared, or to now while it is open.
  private static lasted(item: FindingAlertItem, now: Date): string {
    const end: number = item.clearedAt ? timeOf(item.clearedAt) : now.getTime();

    return forHowLong(end - timeOf(item.since));
  }

  private static toItem(data: {
    period: InstallationHealthHistoryPeriod;
    since: string;
    clearedAt?: string | null | undefined;
  }): FindingAlertItem {
    return {
      findingKey: data.period.findingKey,
      kind: data.period.kind,
      title: data.period.finding.title || data.period.findingKey,
      sentence: data.period.finding.sentence || data.period.finding.title,
      openedAt: data.period.openedAt,
      since: data.since,
      clearedAt: data.clearedAt || null,
      findingId: data.period.finding.id,
      level: data.period.level,
      fix: data.period.finding.fixSentence || "",
      adminPath: data.period.finding.adminPath || null,
      guidePath: data.period.finding.guidePath || null,
    };
  }
}
