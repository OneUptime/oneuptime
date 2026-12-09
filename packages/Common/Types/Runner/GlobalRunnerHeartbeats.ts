import { BUNDLED_GLOBAL_RUNNER_ID } from "./BundledGlobalRunner";
import { SERVER_ALERT_SEE_WHY } from "../ServerSending/ServerAlertSeeWhy";

/*
 * WHETHER THE GLOBAL RUNNERS HEARTBEAT, FOR THE MASTER ADMINS (#12963).
 *
 * Every install runs a global Runner of its own by default
 * (BundledGlobalRunner), and a runbook step that uses global Runners waits
 * for one, then fails, while none heartbeats. A global Runner has no owners
 * to tell, so the master admins hear of one that stopped three ways:
 *
 *   - OneUptime Health names each global Runner that has not heartbeated
 *     for RUNNER_ALIVE_WINDOW_IN_MINUTES of the time OneUptime was
 *     receiving: something to fix while no global Runner heartbeats, worth
 *     a look while another one does. Read live (getSilent), so the finding
 *     is gone as soon as the Runner heartbeats again.
 *   - The Outage Notifications (ServerAlerts) say when one goes offline,
 *     and when none is offline any more, from the marks Workers
 *     Runner:UpdateLiveStatus keeps (Runner.markedOfflineAt, getOutage): a
 *     mark holds for minutes, so their look every five minutes never misses
 *     a Runner that was down for six, and none is made in the grace after
 *     OneUptime's own downtime.
 *   - The server setup checklist says whether a global Runner heartbeats,
 *     while there is one.
 *
 * A global Runner that never heartbeated is not silent: nobody started it
 * yet, and only the checklist says that no global Runner heartbeats. While
 * Runbooks and Code are both switched off on the server, no work runs on a
 * Runner, and none of this is said.
 *
 * Pure, with no Node or browser APIs.
 */

// One global Runner, as the master admins are told of it.
export interface GlobalRunnerHeartbeat {
  id: string;
  name: string;
  // When it last heartbeated (ISO); null when it never has.
  lastAlive: string | null;
  /*
   * When Workers Runner:UpdateLiveStatus marked it offline (ISO); null
   * while it is not marked. Left out where only its heartbeat is read.
   */
  markedOfflineAt?: string | null | undefined;
}

// The global Runners, as they stand.
export interface GlobalRunnerHeartbeats {
  runners: Array<GlobalRunnerHeartbeat>;
  /*
   * A last heartbeat at or before this (ISO) is silence: the alive window,
   * in the time OneUptime was receiving (ReceivingCoverage).
   */
  silentBefore: string;
}

// What the Outage Notifications say of the global Runners, from the marks.
export interface GlobalRunnersOutage {
  // A global Runner is marked offline.
  isFailing: boolean;
  // The global Runners marked offline, the one silent longest first.
  offline: Array<GlobalRunnerHeartbeat>;
  // The global Runners that have ever heartbeated, marked or not.
  total: number;
}

/*
 * Where an Outage Notification sends the master admins: OneUptime Health
 * names each global Runner that is silent, and its fix. The job puts its
 * address in its place (#12790).
 */
const SEE_WHY: string = SERVER_ALERT_SEE_WHY;

const readTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);

  return Number.isNaN(time) ? null : time;
};

// The one silent longest first; one whose time does not read, last.
const bySilentLongest: (
  runners: Array<GlobalRunnerHeartbeat>,
) => Array<GlobalRunnerHeartbeat> = (
  runners: Array<GlobalRunnerHeartbeat>,
): Array<GlobalRunnerHeartbeat> => {
  return [...runners].sort(
    (a: GlobalRunnerHeartbeat, b: GlobalRunnerHeartbeat): number => {
      return (
        (readTime(a.lastAlive) ?? Number.MAX_SAFE_INTEGER) -
        (readTime(b.lastAlive) ?? Number.MAX_SAFE_INTEGER)
      );
    },
  );
};

export default class GlobalRunnerHeartbeatsUtil {
  // The global Runner the install runs itself (BundledGlobalRunner).
  public static isBundled(runner: { id: string }): boolean {
    return runner.id === BUNDLED_GLOBAL_RUNNER_ID;
  }

  // What a global Runner is called: its name, or its ID when it has none.
  public static getName(runner: GlobalRunnerHeartbeat): string {
    return runner.name.trim() || runner.id;
  }

  /*
   * Each global Runner that heartbeated once and is silent now, the one
   * silent longest first. None when they were not read, or when the time
   * silence starts does not read: nothing is said that cannot be told.
   */
  public static getSilent(
    heartbeats: GlobalRunnerHeartbeats | null | undefined,
  ): Array<GlobalRunnerHeartbeat> {
    const silentBefore: number | null = readTime(heartbeats?.silentBefore);

    if (!heartbeats || silentBefore === null) {
      return [];
    }

    return bySilentLongest(
      heartbeats.runners.filter((runner: GlobalRunnerHeartbeat): boolean => {
        const lastAlive: number | null = readTime(runner.lastAlive);

        return lastAlive !== null && lastAlive <= silentBefore;
      }),
    );
  }

  // Whether a global Runner heartbeats now.
  public static isAnyHeartbeating(
    heartbeats: GlobalRunnerHeartbeats | null | undefined,
  ): boolean {
    const silentBefore: number | null = readTime(heartbeats?.silentBefore);

    if (!heartbeats || silentBefore === null) {
      return false;
    }

    return heartbeats.runners.some((runner: GlobalRunnerHeartbeat): boolean => {
      const lastAlive: number | null = readTime(runner.lastAlive);

      return lastAlive !== null && lastAlive > silentBefore;
    });
  }

  /*
   * What the Outage Notifications say of the global Runners, from the marks
   * Workers Runner:UpdateLiveStatus keeps: failing while one is marked
   * offline, working once none is. Null - nothing to say - when no global
   * Runner has ever heartbeated, or none was read.
   */
  public static getOutage(
    runners: Array<GlobalRunnerHeartbeat> | null | undefined,
  ): GlobalRunnersOutage | null {
    const ran: Array<GlobalRunnerHeartbeat> = (runners || []).filter(
      (runner: GlobalRunnerHeartbeat): boolean => {
        return readTime(runner.lastAlive) !== null;
      },
    );

    if (ran.length === 0) {
      return null;
    }

    const offline: Array<GlobalRunnerHeartbeat> = bySilentLongest(
      ran.filter((runner: GlobalRunnerHeartbeat): boolean => {
        return readTime(runner.markedOfflineAt) !== null;
      }),
    );

    return {
      isFailing: offline.length > 0,
      offline: offline,
      total: ran.length,
    };
  }

  /*
   * How an Outage Notification names a global Runner: "Global Runner
   * eu-west", or its name alone when that already says Runner - the one the
   * install runs itself is called "Global Runner".
   */
  public static getLabel(runner: GlobalRunnerHeartbeat): string {
    const name: string = GlobalRunnerHeartbeatsUtil.getName(runner);

    return name.toLowerCase().includes("runner")
      ? name
      : `Global Runner ${name}`;
  }

  /*
   * An Outage Notification's words: a title and one sentence, short enough
   * for an SMS. The names of several are left to OneUptime Health, which
   * lists each one.
   */
  public static getOutageText(data: {
    isFailing: boolean;
    server: string;
    outage: GlobalRunnersOutage | null;
  }): { title: string; body: string } {
    const server: string = data.server;
    const offline: Array<GlobalRunnerHeartbeat> = data.outage?.offline || [];

    if (!data.isFailing || offline.length === 0) {
      return {
        title: `Global Runners of ${server} heartbeat again`,
        body: `Global Runners of ${server} heartbeat again: none is offline.`,
      };
    }

    const total: number = Math.max(data.outage?.total || 0, offline.length);
    const whatHappens: string =
      total > offline.length
        ? "runbook steps run on the other global Runners."
        : "runbook steps that use global Runners wait and then fail.";
    const which: string =
      offline.length === 1
        ? `${GlobalRunnerHeartbeatsUtil.getLabel(offline[0]!)} of ${server} is offline`
        : `${offline.length} global Runners of ${server} are offline`;

    return {
      title: which,
      body: `${which}: ${whatHappens} ${SEE_WHY}`,
    };
  }
}
