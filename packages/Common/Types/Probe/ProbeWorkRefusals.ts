import { JSONObject } from "../JSON";

/*
 * APP REPLICAS THAT DO NOT HAND THE PROBES THEIR WORK (OneUptime issues
 * #11322 and #11323).
 *
 * On 27 November 2026 every App replica of OneUptime Cloud answered every
 * probe's request for monitors busy, for twelve hours: the probe scheduling
 * limit had lost its slots (#11292). Every probe fell behind. Every probe's
 * page told its owner to update the probe or raise PROBE_MONITORING_WORKERS,
 * and people resized probes that were fine. The master admins' Outage
 * Notifications said nothing: they cover email, global probes that stop
 * reporting and a global probe that falls behind, never the replicas.
 *
 * Each replica's probe scheduling limit knows (ProbeSchedulingRefusalAlarm,
 * #11321): a lane that answers most of its requests busy for minutes raises
 * the `probe-scheduling-refused` alarm. The alarm's episode goes into the
 * view each replica writes to Valkey (ProbeSchedulingFleetMetrics). An
 * episode runs from the first request refused by a run that raised the
 * alarm, through every run that raised it again within
 * REFUSAL_EPISODE_QUIET_MS of the last one's end, so a replica that flaps
 * is one episode. One reader reads every replica's
 * (ProbeSchedulingFleetMetrics.readWorkRefusals) and hands back these, of
 * the work lane: the lane that hands out a probe's monitors, network
 * devices and the rest of its work, never its Test Monitor runs.
 *
 * Three places read them:
 *
 *   - a probe's page in the Dashboard (getWorkStatus), which then says that
 *     OneUptime is not handing the probe its work, rather than telling its
 *     owner to resize it. It never names a replica.
 *   - the master admins' Outage Notifications (ServerAlerts), once an
 *     episode, with which replicas, since when and how many probes;
 *   - OneUptime Health in the Admin Dashboard (InstallationHealth).
 *
 * Pure: the server, its jobs and both dashboards read the same rules.
 */

/*
 * A replica that refuses again within this long of its last refusing
 * minute is in the same episode, so one that flaps is told of once.
 */
export const REFUSAL_EPISODE_QUIET_MS: number = 30 * 60 * 1000;

/*
 * A probe's page says OneUptime is not handing it work while a replica
 * refuses, and this long after: a probe handed its work again catches up
 * within minutes, and says Behind until it has.
 */
export const PROBE_WORK_REFUSED_PAGE_AFTER_MS: number = 10 * 60 * 1000;

// One App replica's episode of refusing the probes their work.
export interface ProbeWorkRefusal {
  // The replica: its host name and process (on Kubernetes, the pod's name).
  replica: string;
  // The first request the episode refused (ISO).
  since: string;
  // The end of its latest refusing minute (ISO).
  lastRefusingAt: string;
  // Whether it still answers most probe requests busy.
  isRefusingNow: boolean;
  // The requests of the episode's refusing runs, and how many it refused.
  asked: number;
  refused: number;
  // How many probes it refused work, each once.
  probes: number;
}

// Every App replica's, as one reader read them.
export interface ProbeWorkRefusals {
  // The replicas in an episode, the earliest first. Empty: none is.
  replicas: Array<ProbeWorkRefusal>;
  // The App replicas whose view was read.
  replicasReporting: number;
}

/*
 * What a probe's page is told: whether OneUptime hands the probes their
 * work, never by which replica.
 */
export interface ProbeWorkStatus {
  // False: the replicas could not be read, so nothing is known.
  isKnown: boolean;
  /*
   * Since when App replicas have answered most probe requests for work
   * busy (ISO), while one does or did in the last
   * PROBE_WORK_REFUSED_PAGE_AFTER_MS. Null: they hand out the work.
   */
  refusedSince: string | null;
}

const toTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);

  return Number.isNaN(time) ? null : time;
};

export default class ProbeWorkRefusalsUtil {
  // Whether any replica is in an episode of refusing the probes their work.
  public static isRefusing(refusals: ProbeWorkRefusals | null): boolean {
    return Boolean(refusals && refusals.replicas.length > 0);
  }

  // Whether any replica still answers most probe requests busy.
  public static isRefusingNow(refusals: ProbeWorkRefusals | null): boolean {
    return Boolean(
      refusals?.replicas.some((replica: ProbeWorkRefusal): boolean => {
        return replica.isRefusingNow;
      }),
    );
  }

  // The replicas that still answer most probe requests busy.
  public static getRefusingNow(
    refusals: ProbeWorkRefusals | null,
  ): Array<ProbeWorkRefusal> {
    return (refusals?.replicas || []).filter(
      (replica: ProbeWorkRefusal): boolean => {
        return replica.isRefusingNow;
      },
    );
  }

  // When the earliest of `replicas` began refusing, or null.
  public static getSince(replicas: Array<ProbeWorkRefusal>): Date | null {
    let earliest: number | null = null;

    for (const replica of replicas) {
      const since: number | null = toTime(replica.since);

      if (since !== null && (earliest === null || since < earliest)) {
        earliest = since;
      }
    }

    return earliest === null ? null : new Date(earliest);
  }

  // When the last of `replicas` stopped refusing, or null.
  public static getLastRefusingAt(
    replicas: Array<ProbeWorkRefusal>,
  ): Date | null {
    let latest: number | null = null;

    for (const replica of replicas) {
      const at: number | null = toTime(replica.lastRefusingAt);

      if (at !== null && (latest === null || at > latest)) {
        latest = at;
      }
    }

    return latest === null ? null : new Date(latest);
  }

  /*
   * How many probes the replicas refused work, at least. Each replica
   * counts its own, and a probe's requests reach more than one replica,
   * so the count is the most any one of them refused.
   */
  public static getProbeCount(replicas: Array<ProbeWorkRefusal>): number {
    return replicas.reduce((most: number, replica: ProbeWorkRefusal) => {
      return Math.max(most, replica.probes);
    }, 0);
  }

  /*
   * What a probe's page is told at `now` (see ProbeWorkStatus): since when
   * the replicas that refuse now, or did within the last
   * PROBE_WORK_REFUSED_PAGE_AFTER_MS, began.
   */
  public static getWorkStatus(
    refusals: ProbeWorkRefusals | null,
    now: Date,
  ): ProbeWorkStatus {
    if (!refusals) {
      return { isKnown: false, refusedSince: null };
    }

    const recent: Array<ProbeWorkRefusal> = refusals.replicas.filter(
      (replica: ProbeWorkRefusal): boolean => {
        const lastRefusingAt: number | null = toTime(replica.lastRefusingAt);

        return (
          replica.isRefusingNow ||
          (lastRefusingAt !== null &&
            now.getTime() - lastRefusingAt < PROBE_WORK_REFUSED_PAGE_AFTER_MS)
        );
      },
    );

    const since: Date | null = ProbeWorkRefusalsUtil.getSince(recent);

    return {
      isKnown: true,
      refusedSince: since ? since.toISOString() : null,
    };
  }

  // The status as a page reads it back, strictly: anything else is unknown.
  public static parseWorkStatus(value: unknown): ProbeWorkStatus {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return { isKnown: false, refusedSince: null };
    }

    const json: JSONObject = value as JSONObject;
    const refusedSince: unknown = json["refusedSince"];

    return {
      isKnown: json["isKnown"] === true,
      refusedSince:
        json["isKnown"] === true &&
        typeof refusedSince === "string" &&
        toTime(refusedSince) !== null
          ? refusedSince
          : null,
    };
  }
}
