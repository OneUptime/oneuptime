import { BUNDLED_GLOBAL_RUNNER_ID } from "./BundledGlobalRunner";

/*
 * WHETHER THE GLOBAL RUNNERS HEARTBEAT, FOR THE MASTER ADMINS (#12963).
 *
 * Every install runs a global Runner of its own by default
 * (BundledGlobalRunner), and a runbook step that uses global Runners waits
 * for one, then fails, while none heartbeats. A global Runner has no owners
 * to tell, so the master admins are told of one that stopped:
 *
 *   - OneUptime Health names each global Runner that has not heartbeated
 *     for RUNNER_ALIVE_WINDOW_IN_MINUTES of the time OneUptime was
 *     receiving: something to fix while no global Runner heartbeats, worth
 *     a look while another one does. Read live (getSilent), so the finding
 *     is gone as soon as the Runner heartbeats again.
 *   - The server setup checklist says whether a global Runner heartbeats,
 *     while there is one.
 *   - The Outage Notifications say when one goes offline, and when none is
 *     offline any more: rust/crates/ou-workers/src/executors/
 *     server_alert_subjects.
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

const readTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);

  return Number.isNaN(time) ? null : time;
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

    return heartbeats.runners
      .filter((runner: GlobalRunnerHeartbeat): boolean => {
        const lastAlive: number | null = readTime(runner.lastAlive);

        return lastAlive !== null && lastAlive <= silentBefore;
      })
      .sort((a: GlobalRunnerHeartbeat, b: GlobalRunnerHeartbeat): number => {
        return (readTime(a.lastAlive) || 0) - (readTime(b.lastAlive) || 0);
      });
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
}
