import { translationKey } from "../Translator";
import {
  TelemetryIngestRefusalSignal,
  TelemetryIngestRefusals,
  TelemetryIngestRefusedProject,
  TelemetryIngestRefusingAll,
  TelemetryIngestRefusingAllForWal,
  TelemetryIngestWalRefusedProject,
} from "../Telemetry/TelemetryIngestRefusals";

/*
 * WHAT ONEUPTIME HEALTH SAYS OF THE TELEMETRY ONEUPTIME REFUSES (#12764).
 *
 * The processes that take telemetry refuse it for the telemetry queue's
 * sake (TelemetryIngestShedding): one project's signal once too many of its
 * batches wait, and every project's while the Valkey that holds the queue
 * is past TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT of its memory. The
 * senders retry, so the data arrives late, or never once their own retries
 * run out - and a project owner whose logs stopped found Health saying all
 * was well. Now each refusal is a finding (InstallationHealth's
 * telemetryRefusedFindings), from what the processes say they refuse
 * (TelemetryIngestRefusals) and from Health's own reading of that Valkey's
 * memory:
 *
 *   - telemetry-refused-all, something to fix: every project's telemetry
 *     is refused;
 *   - telemetry-refused-project-<project>-<signal>, worth a look: one
 *     project's signal is refused while every other project is taken. One
 *     a refused signal, however many processes refuse it, for the
 *     TELEMETRY_REFUSED_LISTED_PROJECTS projects with the most waiting; one
 *     more finding counts the rest.
 *
 * This release refuses for reasons of its own too (#15526), each its own
 * finding, as Node's words speak of Valkey and the queue:
 *
 *   - telemetry-refused-buffer, something to fix: every project's telemetry
 *     is refused on the hosts whose processes' telemetry buffer on disk is
 *     nearly full, naming them, how full the fullest is, and the shares it
 *     refuses from and takes telemetry again under;
 *   - telemetry-refused-buffer-project-<project>, worth a look: a project
 *     holding most of a half-full buffer is refused, for the
 *     TELEMETRY_REFUSED_LISTED_PROJECTS with the largest share; one more
 *     finding counts the rest;
 *   - telemetry-refused-clickhouse, something to fix: every project's
 *     telemetry is refused while ClickHouse refuses inserts.
 *
 * Each clears within a minute of the refusal ending: a process takes back
 * what it said once it refuses nothing, and what it said lasts a minute.
 * The words are here, beside the catalogue's (INSTALLATION_HEALTH_WORDS),
 * so the Admin Dashboard translates them as it translates every finding.
 */

// The projects named one finding each; the rest are counted in one more.
export const TELEMETRY_REFUSED_LISTED_PROJECTS: number = 10;

// Where the projects not named one by one are found: Admin Dashboard > Projects.
export const TELEMETRY_REFUSED_PROJECTS_PATH: string = "/admin/projects";

/*
 * Where a project's refusals of the past day are shown, and its budgets set:
 * Admin Dashboard > Projects > the project > Ingestion Budgets.
 */
export const getTelemetryRefusedProjectPath: (projectId: string) => string = (
  projectId: string,
): string => {
  return `${TELEMETRY_REFUSED_PROJECTS_PATH}/${projectId}/ingestion-budgets`;
};

/*
 * How many of a project's batches of a signal wait, the signal named in the
 * reader's language: "12000 batches of logs".
 */
export const TELEMETRY_REFUSED_BATCHES: Readonly<
  Record<TelemetryIngestRefusalSignal, Readonly<{ one: string; other: string }>>
> = {
  [TelemetryIngestRefusalSignal.Logs]: {
    one: translationKey("{{count}} batch of logs"),
    other: translationKey("{{count}} batches of logs"),
  },
  [TelemetryIngestRefusalSignal.Traces]: {
    one: translationKey("{{count}} batch of traces"),
    other: translationKey("{{count}} batches of traces"),
  },
  [TelemetryIngestRefusalSignal.Metrics]: {
    one: translationKey("{{count}} batch of metrics"),
    other: translationKey("{{count}} batches of metrics"),
  },
  [TelemetryIngestRefusalSignal.Profiles]: {
    one: translationKey("{{count}} batch of profiles"),
    other: translationKey("{{count}} batches of profiles"),
  },
  [TelemetryIngestRefusalSignal.SecurityEvents]: {
    one: translationKey("{{count}} batch of security events"),
    other: translationKey("{{count}} batches of security events"),
  },
  [TelemetryIngestRefusalSignal.SessionReplay]: {
    one: translationKey("{{count}} batch of session replays"),
    other: translationKey("{{count}} batches of session replays"),
  },
  [TelemetryIngestRefusalSignal.ProductAnalyticsEvents]: {
    one: translationKey("{{count}} batch of product analytics events"),
    other: translationKey("{{count}} batches of product analytics events"),
  },
  [TelemetryIngestRefusalSignal.KubernetesCost]: {
    one: translationKey("{{count}} batch of Kubernetes cost reports"),
    other: translationKey("{{count}} batches of Kubernetes cost reports"),
  },
};

/*
 * How many batches of one kind a project may have waiting
 * (TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT), in the reader's digits.
 */
export const TELEMETRY_REFUSED_LIMIT: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} batch"),
  other: translationKey("{{count}} batches"),
};

// How many more projects are refused than are named.
export const TELEMETRY_REFUSED_MORE_PROJECTS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} more project"),
  other: translationKey("{{count}} more projects"),
};

/*
 * valkey-memory's words for the Valkey that holds the telemetry queue once
 * it is at the line from which telemetry is refused: something to fix from
 * there, not only from VALKEY_MEMORY_FIX_PERCENT.
 */
export const VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS: string = translationKey(
  "{{instance}} is using {{percent}}% of its memory limit ({{used}} of {{max}}), and OneUptime refuses telemetry from {{limit}}%, so every project's telemetry is being refused. When memory fills, writes fail and jobs stop.",
);

// The Valkey that holds the telemetry queue, as a finding names it.
export const TELEMETRY_QUEUE_VALKEY_NAMES: Readonly<{
  valkey: string;
  queueValkey: string;
}> = {
  valkey: "Valkey",
  queueValkey: "Queue Valkey",
};

// Every project's telemetry refused, and why.
export interface TelemetryRefusedAllVerdict {
  // "Valkey", or "Queue Valkey" when a separate one holds the queue.
  instance: string;
  // How full it is, in whole percent of its maxmemory.
  percent: number;
  // The line it is past (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT).
  limitPercent: number;
}

// The most hosts a finding names; the rest are counted, "+3", as the processes' findings count theirs.
export const TELEMETRY_REFUSED_HOSTS_NAMED_AT_MOST: number = 5;

// Every project's telemetry refused for a buffer on disk that is nearly full (#15526).
export interface TelemetryRefusedBufferVerdict {
  // The hosts whose processes refuse it: "app-0, app-1", at most five and how many more.
  hosts: string;
  // How full the fullest buffer is, in whole percent of what it may hold.
  percent: number;
  // The share a process refuses from, and the share under which it takes telemetry again.
  limitPercent: number;
  releasePercent: number;
}

// Hosts as a finding names them: in order, at most five, and how many more.
export const describeRefusingHosts: (hosts: Array<string>) => string = (
  hosts: Array<string>,
): string => {
  const named: Array<string> = hosts.slice(
    0,
    TELEMETRY_REFUSED_HOSTS_NAMED_AT_MOST,
  );

  if (hosts.length > TELEMETRY_REFUSED_HOSTS_NAMED_AT_MOST) {
    named.push(`+${hosts.length - TELEMETRY_REFUSED_HOSTS_NAMED_AT_MOST}`);
  }

  return named.join(", ");
};

// The Valkey memory Health read itself: the shape of its Valkey snapshot.
export interface TelemetryQueueValkeyMemory {
  usedMemoryInBytes?: number | null | undefined;
  maxMemoryInBytes?: number | null | undefined;
}

const isMemoryRead: (
  used: number | null | undefined,
  max: number | null | undefined,
) => boolean = (
  used: number | null | undefined,
  max: number | null | undefined,
): boolean => {
  return (
    typeof used === "number" &&
    Number.isFinite(used) &&
    used >= 0 &&
    typeof max === "number" &&
    Number.isFinite(max) &&
    max > 0
  );
};

const getMemoryPercent: (
  used: number | null | undefined,
  max: number | null | undefined,
) => number | null = (
  used: number | null | undefined,
  max: number | null | undefined,
): number | null => {
  return isMemoryRead(used, max)
    ? ((used as number) * 100) / (max as number)
    : null;
};

/*
 * Whether that memory is at the line, as the processes that take telemetry
 * decide it (TelemetryIngestShedding's isValkeyOverMemoryLimit), so Health
 * and they never disagree at the line itself.
 */
const isAtRefuseLine: (
  used: number | null | undefined,
  max: number | null | undefined,
  limitPercent: number,
) => boolean = (
  used: number | null | undefined,
  max: number | null | undefined,
  limitPercent: number,
): boolean => {
  return (
    limitPercent > 0 &&
    isMemoryRead(used, max) &&
    (used as number) >= ((max as number) * limitPercent) / 100
  );
};

export default class TelemetryRefusalsUtil {
  /*
   * Whether every project's bulk telemetry is refused: a process that takes
   * telemetry says it refuses it, or Health's own reading of the Valkey
   * that holds the queue is past the line - then the next telemetry to
   * arrive is refused, even before a process has read it. Null otherwise,
   * and while the line is not known or is off (0).
   */
  public static getRefusingAll(data: {
    refusals: TelemetryIngestRefusals | null | undefined;
    // Health's own reading of the Valkey that holds the queue.
    queueValkey: TelemetryQueueValkeyMemory | null | undefined;
    isQueueValkeySeparate: boolean;
  }): TelemetryRefusedAllVerdict | null {
    const refusals: TelemetryIngestRefusals | null | undefined = data.refusals;

    if (!refusals) {
      return null;
    }

    const instanceOf: (isSeparate: boolean) => string = (
      isSeparate: boolean,
    ): string => {
      return isSeparate
        ? TELEMETRY_QUEUE_VALKEY_NAMES.queueValkey
        : TELEMETRY_QUEUE_VALKEY_NAMES.valkey;
    };

    const ownPercent: number | null = getMemoryPercent(
      data.queueValkey?.usedMemoryInBytes,
      data.queueValkey?.maxMemoryInBytes,
    );

    // What the processes say first: it is what they refuse by.
    if (refusals.isRead && refusals.refusingAll) {
      const said: TelemetryIngestRefusingAll = refusals.refusingAll;
      const limitPercent: number =
        said.valkeyMemoryLimitPercent || refusals.valkeyMemoryLimitPercent;
      const percent: number | null =
        getMemoryPercent(said.usedMemoryInBytes, said.maxMemoryInBytes) ??
        ownPercent;

      return {
        instance: instanceOf(said.isQueueValkeySeparate),
        // A process refuses only past the line, so it is at least that full.
        percent: Math.floor(percent ?? limitPercent),
        limitPercent: limitPercent,
      };
    }

    const limitPercent: number = refusals.valkeyMemoryLimitPercent;

    if (
      ownPercent !== null &&
      isAtRefuseLine(
        data.queueValkey?.usedMemoryInBytes,
        data.queueValkey?.maxMemoryInBytes,
        limitPercent,
      )
    ) {
      return {
        instance: instanceOf(data.isQueueValkeySeparate),
        percent: Math.floor(ownPercent),
        limitPercent: limitPercent,
      };
    }

    return null;
  }

  /*
   * The refused projects' signals to name one finding each: every refused
   * signal of the TELEMETRY_REFUSED_LISTED_PROJECTS projects with the most
   * waiting, the most first, and how many more projects are refused.
   */
  public static getListedProjects(refusals: TelemetryIngestRefusals): {
    listed: Array<TelemetryIngestRefusedProject>;
    moreProjects: number;
  } {
    const projectIds: Array<string> = [];

    // `projects` is the most waiting first, so each project's first is its most.
    for (const project of refusals.projects) {
      if (!projectIds.includes(project.projectId)) {
        projectIds.push(project.projectId);
      }
    }

    const listedIds: Array<string> = projectIds.slice(
      0,
      TELEMETRY_REFUSED_LISTED_PROJECTS,
    );

    return {
      listed: refusals.projects.filter(
        (project: TelemetryIngestRefusedProject): boolean => {
          return listedIds.includes(project.projectId);
        },
      ),
      moreProjects: projectIds.length - listedIds.length,
    };
  }

  /*
   * Whether every project's bulk telemetry is refused for a buffer on disk
   * that is nearly full, as the processes say (#15526). A process takes
   * telemetry again only once its buffer is under the release share, so it
   * can refuse while its buffer is under the line: both are said. A process
   * that wrote no release share takes telemetry again under the line, and
   * one that wrote no reading of its buffer is at least as full as the share
   * it takes telemetry again under. What the buffer holds in memory too may
   * take it past what it may hold on disk: never more than 100% is said.
   */
  public static getRefusingAllForBuffer(
    refusals: TelemetryIngestRefusals,
  ): TelemetryRefusedBufferVerdict | null {
    const wal: TelemetryIngestRefusingAllForWal | null | undefined =
      refusals.refusingAllForWal;

    if (!refusals.isRead || !wal) {
      return null;
    }

    const limitPercent: number = wal.highWaterPercent;
    const releasePercent: number =
      wal.releasePercent > 0 && wal.releasePercent <= limitPercent
        ? wal.releasePercent
        : limitPercent;
    const percent: number | null = getMemoryPercent(
      wal.usedBytes,
      wal.maxBytes,
    );

    return {
      hosts: describeRefusingHosts(wal.hosts),
      percent:
        percent === null
          ? releasePercent
          : Math.min(Math.floor(percent), 100),
      limitPercent: limitPercent,
      releasePercent: releasePercent,
    };
  }

  /*
   * The projects refused for holding most of a buffer to name one finding
   * each, the largest share first, and how many more are refused.
   */
  public static getListedBufferProjects(refusals: TelemetryIngestRefusals): {
    listed: Array<TelemetryIngestWalRefusedProject>;
    moreProjects: number;
  } {
    const projects: Array<TelemetryIngestWalRefusedProject> =
      refusals.walProjects || [];

    return {
      listed: projects.slice(0, TELEMETRY_REFUSED_LISTED_PROJECTS),
      moreProjects: Math.max(
        projects.length - TELEMETRY_REFUSED_LISTED_PROJECTS,
        0,
      ),
    };
  }
}
