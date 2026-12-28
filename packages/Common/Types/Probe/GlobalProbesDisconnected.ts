/*
 * A GLOBAL PROBE THAT STOPPED REPORTING WHILE ANOTHER STILL REPORTS, FOR
 * THE MASTER ADMINS (#12953).
 *
 * A global probe has no project, so no owner is told when one turns
 * Disconnected. While another global probe reports, OneUptime Health names
 * each one that is Disconnected, when it last reported, how many of its
 * monitors no other probe checks and how many are checked from fewer probes
 * than set: something to fix while a monitor of its is checked by no other
 * probe, worth a look otherwise. While none reports, the server setup
 * checklist says that.
 *
 * Its monitors are those a probe would be handed now, by the probes' own
 * rule: enabled on it, not paused or deleted, and of a project that is
 * served. A monitor is checked by no other probe when no other probe that is
 * Connected, global or the project's own, is enabled on it.
 *
 * A probe that never reported has not stopped: nobody started it yet. One
 * that last reported more than GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS ago and
 * that no monitor uses is a row left behind, such as the old row of a probe
 * whose key changed (#12952): the server leaves it out, so it never nags, and
 * Settings > Global Probes lists it as Disconnected, to delete.
 *
 * The Outage Notifications say when one stops too:
 * rust/crates/ou-workers/src/executors/server_alert_subjects.
 *
 * Pure, with no Node or browser APIs.
 */

// A Disconnected global probe that no monitor uses is left out after this long.
export const GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS: number =
  30 * 24 * 60 * 60 * 1000;

// A global probe that stopped reporting, as the master admins are told of it.
export interface DisconnectedGlobalProbe {
  id: string;
  name: string;
  // When it last reported (ISO).
  lastAlive: string;
  // The monitors it is enabled on that a probe would check now.
  monitors: number;
  // Of those, the ones no other Connected probe is enabled on.
  unchecked: number;
}

// A global probe that is Connected.
export interface ReportingGlobalProbe {
  id: string;
  name: string;
}

// The global probes, as they stand.
export interface GlobalProbesDisconnected {
  /*
   * Each global probe that reported once and is Disconnected now, but for
   * a row left behind.
   */
  disconnected: Array<DisconnectedGlobalProbe>;
  // Each global probe that is Connected now.
  reporting: Array<ReportingGlobalProbe>;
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

export default class GlobalProbesDisconnectedUtil {
  // What a global probe is called: its name, or its ID when it has none.
  public static getName(probe: { id: string; name: string }): string {
    return probe.name.trim() || probe.id;
  }

  // Its monitors another probe checks too: checked from fewer probes than set.
  public static getCheckedFromFewer(probe: DisconnectedGlobalProbe): number {
    return Math.max(0, probe.monitors - Math.max(0, probe.unchecked));
  }

  /*
   * Each global probe said to have stopped, the one stopped longest first:
   * one that last reported at a time that reads, while another reports.
   * None while none reports - the server setup checklist says that - or when
   * they were not read.
   */
  public static getStopped(
    facts: GlobalProbesDisconnected | null | undefined,
  ): Array<DisconnectedGlobalProbe> {
    if (!facts || facts.reporting.length === 0) {
      return [];
    }

    return facts.disconnected
      .filter((probe: DisconnectedGlobalProbe): boolean => {
        return readTime(probe.lastAlive) !== null;
      })
      .sort(
        (a: DisconnectedGlobalProbe, b: DisconnectedGlobalProbe): number => {
          return (readTime(a.lastAlive) || 0) - (readTime(b.lastAlive) || 0);
        },
      );
  }
}
