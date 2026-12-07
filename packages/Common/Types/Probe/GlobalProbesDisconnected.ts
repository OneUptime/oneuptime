import ProbeBehindUtil, { ProbeBehindBy } from "./ProbeBehind";
import { SERVER_ALERT_SEE_WHY } from "../ServerSending/ServerAlertSeeWhy";

/*
 * A GLOBAL PROBE THAT STOPPED REPORTING WHILE ANOTHER STILL REPORTS, FOR
 * THE MASTER ADMINS (#12953).
 *
 * A global probe has no project, so no owner is told when one turns
 * Disconnected. While none reports, the server setup checklist and the
 * Outage Notifications say so (ServerAlertSubject.GlobalProbes). While
 * another one still reported, nothing said which one stopped: a monitor set
 * to be checked from two places was checked from one, and a monitor only
 * it checks was not checked at all, with only the Status column of Health >
 * Global Probes to show it. So, while another global probe reports:
 *
 *   - OneUptime Health names each global probe that is Disconnected, when
 *     it last reported, how many of its monitors no other probe checks and
 *     how many are checked from fewer probes than set: something to fix
 *     while a monitor of its is checked by no other probe, worth a look
 *     otherwise.
 *   - The Outage Notifications say when one stops, naming it, and when they
 *     all report again. Each probe is told of once (getNotice): one that
 *     keeps stopping and starting is told of once, and one that stops while
 *     another is still down is told of too.
 *
 * Its monitors are those a probe would be handed now, by the probes' own
 * rule (MonitorProbeService): enabled on it, not paused or deleted, and of
 * a project that is served. A monitor is checked by no other probe when no
 * other probe that is Connected, global or the project's own, is enabled
 * on it.
 *
 * A probe that never reported has not stopped: nobody started it yet. One
 * that last reported more than GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS ago and
 * that no monitor uses is a row left behind, such as the old row of a probe
 * whose key changed (#12952): it is left out, so it never nags, and
 * Settings > Global Probes lists it as Disconnected, to delete.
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

// The global probes, as they stand (GlobalProbesDisconnectedReader).
export interface GlobalProbesDisconnected {
  /*
   * Each global probe that reported once and is Disconnected now, but for
   * a row left behind.
   */
  disconnected: Array<DisconnectedGlobalProbe>;
  // Each global probe that is Connected now.
  reporting: Array<ReportingGlobalProbe>;
}

/*
 * What the Outage Notifications do about the global probes that stopped,
 * against what they last told (ServerAlertSubjectState.about).
 */
export interface GlobalProbesStoppedNotice {
  /*
   * The probes a message names now, or null: nothing to tell. While one is
   * stopped, those no message named yet; once none is, those named that
   * report again.
   */
  tell: Array<string> | null;
  /*
   * The probes the messages named to keep: while one is stopped, those
   * still stopped, so one that is back and stops again is told of again;
   * once none is, all of them, until a message says they report again.
   */
  keep: Array<string>;
}

/*
 * Where an Outage Notification sends the master admins: OneUptime Health
 * names each global probe that stopped, and its fix. The job puts its
 * address in its place (#12790).
 */
const SEE_WHY: string = SERVER_ALERT_SEE_WHY;

// The probes a message names; the rest are counted.
const PROBES_NAMED: number = 2;

const readTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);

  return Number.isNaN(time) ? null : time;
};

/*
 * How long, in the largest whole unit that fits: "12 minutes", "2 days".
 * A message says how long rather than since when: it goes to every master
 * admin at once, and no one reader's zone would be right for all of them.
 */
const forHowLong: (ms: number) => string = (ms: number): string => {
  const amount: ProbeBehindBy = ProbeBehindUtil.getBehindByAmount(
    Math.max(0, ms),
  );

  return `${amount.count} ${amount.unit}${amount.count === 1 ? "" : "s"}`;
};

// "1 monitor is", "3 monitors are".
const monitorsAre: (count: number) => string = (count: number): string => {
  return count === 1 ? "1 monitor is" : `${count} monitors are`;
};

export default class GlobalProbesDisconnectedUtil {
  // What a global probe is called: its name, or its ID when it has none.
  public static getName(probe: { id: string; name: string }): string {
    return probe.name.trim() || probe.id;
  }

  /*
   * A row left behind (see the top of this file): no monitor uses it, and
   * it last reported more than GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS ago.
   */
  public static isLeftBehind(
    probe: DisconnectedGlobalProbe,
    now: Date,
  ): boolean {
    const lastAlive: number | null = readTime(probe.lastAlive);

    return (
      probe.monitors <= 0 &&
      lastAlive !== null &&
      now.getTime() - lastAlive > GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS
    );
  }

  // Its monitors another probe checks too: checked from fewer probes than set.
  public static getCheckedFromFewer(probe: DisconnectedGlobalProbe): number {
    return Math.max(0, probe.monitors - Math.max(0, probe.unchecked));
  }

  // Whether a global probe reports now; false when they were not read.
  public static isAnyReporting(
    facts: GlobalProbesDisconnected | null | undefined,
  ): boolean {
    return Boolean(facts && facts.reporting.length > 0);
  }

  /*
   * Each global probe said to have stopped, the one stopped longest first:
   * one that last reported at a time that reads, while another reports.
   * None while none reports - the server setup checklist says that, and the
   * Outage Notifications' own message (ServerAlertSubject.GlobalProbes) -
   * or when they were not read.
   */
  public static getStopped(
    facts: GlobalProbesDisconnected | null | undefined,
  ): Array<DisconnectedGlobalProbe> {
    if (!facts || !GlobalProbesDisconnectedUtil.isAnyReporting(facts)) {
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

  /*
   * Whether a global probe is stopped while another reports; null - nothing
   * to say - while none reports, or when they were not read.
   */
  public static isFailing(
    facts: GlobalProbesDisconnected | null | undefined,
  ): boolean | null {
    if (!facts || !GlobalProbesDisconnectedUtil.isAnyReporting(facts)) {
      return null;
    }

    return GlobalProbesDisconnectedUtil.getStopped(facts).length > 0;
  }

  /*
   * What the Outage Notifications do now, against what they last told:
   * failing and the probes they named, or working. A probe that stopped is
   * named once; once none is stopped, those named that report again are
   * told of. Those named that are gone since - deleted, or a row left
   * behind - are told of no more: a message that every probe is back would
   * not be true of them.
   */
  public static getNotice(data: {
    facts: GlobalProbesDisconnected;
    toldFailing: boolean;
    // The probes the messages named while failing; left out: not known.
    told: Array<string> | undefined;
  }): GlobalProbesStoppedNotice {
    const stopped: Array<string> = GlobalProbesDisconnectedUtil.getStopped(
      data.facts,
    ).map((probe: DisconnectedGlobalProbe): string => {
      return probe.id;
    });
    const named: Array<string> = data.toldFailing ? data.told || [] : [];

    if (stopped.length > 0) {
      const fresh: Array<string> = stopped.filter((id: string): boolean => {
        return !named.includes(id);
      });

      return {
        tell: fresh.length > 0 ? fresh : null,
        keep: named.filter((id: string): boolean => {
          return stopped.includes(id);
        }),
      };
    }

    if (!data.toldFailing) {
      return { tell: null, keep: [] };
    }

    // Told failing without the probes it named: said again, unnamed.
    if (!data.told) {
      return { tell: [], keep: [] };
    }

    const reporting: Array<string> = data.facts.reporting.map(
      (probe: ReportingGlobalProbe): string => {
        return probe.id;
      },
    );
    const back: Array<string> = named.filter((id: string): boolean => {
      return reporting.includes(id);
    });

    return { tell: back.length > 0 ? back : null, keep: named };
  }

  /*
   * A global probe's monitors, in an Outage Notification: how many no other
   * probe checks, and how many are checked from fewer probes than set.
   */
  public static getMonitorsText(probe: DisconnectedGlobalProbe): string {
    const unchecked: number = Math.max(0, probe.unchecked);
    const fewer: number =
      GlobalProbesDisconnectedUtil.getCheckedFromFewer(probe);

    if (unchecked > 0 && fewer > 0) {
      return `${monitorsAre(unchecked)} checked by no other probe, and ${fewer} ${fewer === 1 ? "is" : "are"} checked from fewer probes than set.`;
    }

    if (unchecked > 0) {
      return `${monitorsAre(unchecked)} checked by no other probe.`;
    }

    if (fewer > 0) {
      return `${monitorsAre(fewer)} checked from fewer probes than set.`;
    }

    return "No monitor uses it.";
  }

  // The first PROBES_NAMED names, and how many more: "Probe-2, Probe-3 and 2 more".
  public static listNames(
    probes: ReadonlyArray<{ id: string; name: string }>,
  ): string {
    const names: Array<string> = probes
      .slice(0, PROBES_NAMED)
      .map((probe: { id: string; name: string }): string => {
        return GlobalProbesDisconnectedUtil.getName(probe);
      });
    const more: number = probes.length - names.length;

    if (more > 0) {
      return `${names.join(", ")} and ${more} more`;
    }

    return names.length === 2 ? `${names[0]} and ${names[1]}` : names.join("");
  }

  /*
   * An Outage Notification's words: a title and one or two sentences, short
   * enough for an SMS. It names the probes the message is about (about):
   * those that stopped, with how long one has not reported and what that
   * leaves of its monitors, or those that report again.
   */
  public static getOutageText(data: {
    isFailing: boolean;
    server: string;
    facts: GlobalProbesDisconnected | null;
    about: Array<string>;
    now: Date;
  }): { title: string; body: string } {
    const server: string = data.server;

    if (!data.isFailing) {
      const back: Array<ReportingGlobalProbe> = (
        data.facts?.reporting || []
      ).filter((probe: ReportingGlobalProbe): boolean => {
        return data.about.includes(probe.id);
      });

      if (back.length === 1) {
        const name: string = GlobalProbesDisconnectedUtil.getName(back[0]!);

        return {
          title: `Global probe ${name} of ${server} reports again`,
          body: `Global probe ${name} of ${server} reports again.`,
        };
      }

      if (back.length > 1) {
        return {
          title: `${back.length} global probes of ${server} report again`,
          body: `${back.length} global probes of ${server} report again: ${GlobalProbesDisconnectedUtil.listNames(back)}.`,
        };
      }

      return {
        title: `Global probes of ${server} all report again`,
        body: `Global probes of ${server} all report again.`,
      };
    }

    const stopped: Array<DisconnectedGlobalProbe> =
      GlobalProbesDisconnectedUtil.getStopped(data.facts).filter(
        (probe: DisconnectedGlobalProbe): boolean => {
          return data.about.includes(probe.id);
        },
      );

    if (stopped.length === 1) {
      const probe: DisconnectedGlobalProbe = stopped[0]!;
      const name: string = GlobalProbesDisconnectedUtil.getName(probe);

      return {
        title: `Global probe ${name} of ${server} stopped reporting`,
        body: `Global probe ${name} of ${server} has not reported for ${forHowLong(data.now.getTime() - (readTime(probe.lastAlive) || 0))}. ${GlobalProbesDisconnectedUtil.getMonitorsText(probe)} ${SEE_WHY}`,
      };
    }

    if (stopped.length > 1) {
      const whatItLeaves: string = stopped.some(
        (probe: DisconnectedGlobalProbe): boolean => {
          return probe.unchecked > 0;
        },
      )
        ? "Some of their monitors are checked by no other probe."
        : stopped.some((probe: DisconnectedGlobalProbe): boolean => {
              return probe.monitors > 0;
            })
          ? "Their monitors are checked from fewer probes than set."
          : "No monitor uses them.";

      return {
        title: `${stopped.length} global probes of ${server} stopped reporting`,
        body: `${stopped.length} global probes of ${server} stopped reporting: ${GlobalProbesDisconnectedUtil.listNames(stopped)}. ${whatItLeaves} ${SEE_WHY}`,
      };
    }

    return {
      title: `A global probe of ${server} stopped reporting`,
      body: `A global probe of ${server} stopped reporting while another still reports. ${SEE_WHY}`,
    };
  }
}
