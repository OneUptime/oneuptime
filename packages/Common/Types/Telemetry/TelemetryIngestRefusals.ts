/*
 * WHAT THE PROCESSES THAT TAKE TELEMETRY REFUSE NOW, FOR ONEUPTIME HEALTH
 * (#12764).
 *
 * Each process that takes telemetry decides for itself, every ten seconds
 * while telemetry arrives, what it refuses for the telemetry queue's sake
 * (Server/Utils/Telemetry/TelemetryIngestShedding):
 *
 *   - one project's signal, once about TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT
 *     of its batches wait in the queue: that project's senders of that
 *     signal are answered 429 or RESOURCE_EXHAUSTED and retry later;
 *   - every project's bulk telemetry, while the Valkey that holds the queue
 *     uses more than TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT of its
 *     maxmemory.
 *
 * Until now the only trace of either was one error line in the log of each
 * process that decided it. So while a process refuses anything it writes
 * what, as a TelemetryIngestRefusalsSnapshot, to Valkey, where it lasts a
 * minute - as long as the process itself goes on deciding by it - unless
 * the process writes again or takes it back
 * (Server/Utils/Telemetry/TelemetryIngestRefusalsFleet). OneUptime Health
 * reads every process's and adds them up here: a project that every pod
 * refuses is one refusal, not one a pod.
 *
 * This release refuses for three more reasons the Node release never had
 * (#15526), written in the same snapshot under fields of their own, which a
 * Node release's reader ignores: every project's bulk telemetry while the
 * process's own telemetry buffer on disk is nearly full; one project's
 * while that buffer is half full and the project holds most of it; and
 * every project's while ClickHouse refuses inserts, where the process is
 * set to. A snapshot without them, as a Node release's process writes it,
 * still reads, and refuses none of them.
 *
 * Pure, with no Node or browser APIs.
 */

/*
 * A signal as a refusal names it: TelemetryIngestShedding's slugs
 * (getTelemetryIngestSheddingSignalSlug; a test holds the two together).
 */
export enum TelemetryIngestRefusalSignal {
  Logs = "logs",
  Traces = "traces",
  Metrics = "metrics",
  Profiles = "profiles",
  SecurityEvents = "security-events",
  SessionReplay = "session-replay",
  ProductAnalyticsEvents = "product-analytics-events",
  KubernetesCost = "kubernetes-cost",
}

// One project's signal one process refuses, as it writes it.
export interface TelemetryIngestRefusedProjectSnapshot {
  projectId: string;
  signal: TelemetryIngestRefusalSignal;
  // About how many of the project's batches of the signal wait in the queue.
  estimatedQueuedBatches: number;
}

/*
 * One project one process refuses for holding most of its telemetry buffer
 * on disk, as it writes it (#15526): this release's own.
 */
export interface TelemetryIngestWalRefusedProjectSnapshot {
  projectId: string;
  // Its share of the telemetry the buffer holds, in whole percent.
  sharePercent: number;
}

// What one process that takes telemetry refuses, as it writes it.
export interface TelemetryIngestRefusalsSnapshot {
  // Which process: its host name and process id.
  process: string;
  /*
   * When it read the queue, by its own clock. For reading only: how long a
   * snapshot counts is Valkey's expiry, so a process whose clock is off is
   * neither dropped early nor kept late.
   */
  readAt: number;
  // The limits it decides by (0: that refusal is off).
  projectQueueLimit: number;
  valkeyMemoryLimitPercent: number;
  // Every project's bulk telemetry is refused: Valkey is over the line.
  isRefusingAll: boolean;
  // The memory of the Valkey that holds the queue, as it last read it; null when it did not.
  usedMemoryInBytes: number | null;
  maxMemoryInBytes: number | null;
  // Whether that is a separate queue Valkey (VALKEY_QUEUE_HOST, valkey.queue).
  isQueueValkeySeparate: boolean;
  projects: Array<TelemetryIngestRefusedProjectSnapshot>;
  /*
   * This release's own (#15526): the Node release had no buffer on disk and
   * never refused for ClickHouse, so its processes write none of these, and
   * its readers ignore them. The share of the process's telemetry buffer on
   * disk from which it refuses every project's bulk telemetry, and the share
   * under which it takes it again (0: that refusal is off).
   */
  walHighWaterPercent?: number;
  walReleasePercent?: number;
  // The share of a half-full buffer from which one project is refused (0: off).
  walProjectSharePercent?: number;
  // Every project's bulk telemetry is refused: its buffer is past the line.
  isRefusingAllForWal?: boolean;
  // What its buffer holds, on disk and in memory, and may hold; null when it did not read it.
  walUsedBytes?: number | null;
  walMaxBytes?: number | null;
  // The projects it refuses for holding most of its half-full buffer.
  walProjects?: Array<TelemetryIngestWalRefusedProjectSnapshot>;
  // Every project's bulk telemetry is refused while ClickHouse refuses inserts.
  isRefusingAllForClickhouse?: boolean;
}

// Every project's bulk telemetry refused, with the Valkey memory it is refused for.
export interface TelemetryIngestRefusingAll {
  usedMemoryInBytes: number | null;
  maxMemoryInBytes: number | null;
  valkeyMemoryLimitPercent: number;
  isQueueValkeySeparate: boolean;
}

/*
 * Every project's bulk telemetry refused on the hosts whose processes'
 * telemetry buffer on disk is nearly full, with the fullest buffer.
 */
export interface TelemetryIngestRefusingAllForWal {
  // The hosts those processes run on, each once, in order.
  hosts: Array<string>;
  // What the fullest buffer holds and may hold.
  usedBytes: number | null;
  maxBytes: number | null;
  // The share its process refuses from, and the share under which it takes telemetry again.
  highWaterPercent: number;
  releasePercent: number;
}

// One project refused for holding most of a half-full buffer, whichever processes refuse it.
export interface TelemetryIngestWalRefusedProject {
  projectId: string;
  // Its name, when PostgreSQL could say; null otherwise.
  projectName: string | null;
  // The most of any process's buffer it holds, in whole percent.
  sharePercent: number;
  // The share from which it is refused, as that process has it.
  shareLimitPercent: number;
}

// One project's signal refused, whichever processes refuse it.
export interface TelemetryIngestRefusedProject {
  projectId: string;
  // Its name, when PostgreSQL could say; null otherwise.
  projectName: string | null;
  signal: TelemetryIngestRefusalSignal;
  // The most any process estimates.
  estimatedQueuedBatches: number;
  // The limit it is over, as the process that refuses it has it.
  projectQueueLimit: number;
}

// What OneUptime Health reads (InstallationHealthFacts.telemetryIngestRefusals).
export interface TelemetryIngestRefusals {
  /*
   * The limits, as the process that reads this has them: every process
   * reads the same settings (the Helm chart gives every pod one block, and
   * Docker Compose one config.env).
   */
  valkeyMemoryLimitPercent: number;
  projectQueueLimit: number;
  /*
   * False when what the processes wrote could not be read: then neither of
   * the two below says anything, and Health says it could not check.
   */
  isRead: boolean;
  refusingAll: TelemetryIngestRefusingAll | null;
  // Each project and signal refused, the most waiting first.
  projects: Array<TelemetryIngestRefusedProject>;
  // This release's own (#15526): every project's refused for a buffer that is nearly full.
  refusingAllForWal?: TelemetryIngestRefusingAllForWal | null;
  // Each project refused for holding most of a buffer, the largest share first.
  walProjects?: Array<TelemetryIngestWalRefusedProject>;
  // Every project's refused while ClickHouse refuses inserts.
  isRefusingAllForClickhouse?: boolean;
}

// The most refusals one snapshot is read with: a sample of the queue names far fewer.
export const TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS: number = 500;

/*
 * The most projects one snapshot is read with as refused for its buffer: no
 * more can each hold a whole percent of it.
 */
export const TELEMETRY_INGEST_WAL_REFUSALS_MAX_PROJECTS: number = 100;

const PROJECT_ID_PATTERN: RegExp =
  /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;

const MAX_PROCESS_NAME_LENGTH: number = 256;

const isWholeCount: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return (
    typeof value === "number" &&
    Number.isFinite(value) &&
    Number.isInteger(value) &&
    value >= 0
  );
};

const readBytes: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : null;
};

// A share as a process writes one, in whole percent from 0 to 100; 0 when it wrote none to read.
const readPercent: (value: unknown) => number = (value: unknown): number => {
  return isWholeCount(value) ? Math.min(value, 100) : 0;
};

/*
 * The projects a process refuses for holding most of its buffer, as it
 * wrote them: none where it wrote no share they are refused from. One that
 * cannot be read is left out.
 */
const readWalProjects: (
  value: unknown,
  sharePercent: number,
) => Array<TelemetryIngestWalRefusedProjectSnapshot> = (
  value: unknown,
  sharePercent: number,
): Array<TelemetryIngestWalRefusedProjectSnapshot> => {
  if (!Array.isArray(value) || sharePercent === 0) {
    return [];
  }

  const projects: Array<TelemetryIngestWalRefusedProjectSnapshot> = [];

  for (const entry of (value as Array<unknown>).slice(
    0,
    TELEMETRY_INGEST_WAL_REFUSALS_MAX_PROJECTS,
  )) {
    const project: Record<string, unknown> | null =
      entry && typeof entry === "object" && !Array.isArray(entry)
        ? (entry as Record<string, unknown>)
        : null;

    if (
      !project ||
      typeof project["projectId"] !== "string" ||
      !PROJECT_ID_PATTERN.test(project["projectId"]) ||
      typeof project["sharePercent"] !== "number" ||
      !Number.isFinite(project["sharePercent"]) ||
      project["sharePercent"] < 0
    ) {
      continue;
    }

    projects.push({
      projectId: project["projectId"].toLowerCase(),
      sharePercent: Math.min(Math.round(project["sharePercent"]), 100),
    });
  }

  return projects;
};

// The host a process runs on, from its name: "<host>:<process id>".
const hostOf: (processName: string) => string = (
  processName: string,
): string => {
  const colon: number = processName.lastIndexOf(":");

  return colon >= 0 ? processName.slice(0, colon) : processName;
};

// How full a buffer is, as a share of what it may hold; 0 when that is not known.
const walShareOf: (snapshot: TelemetryIngestRefusalsSnapshot) => number = (
  snapshot: TelemetryIngestRefusalsSnapshot,
): number => {
  const used: number | null | undefined = snapshot.walUsedBytes;
  const max: number | null | undefined = snapshot.walMaxBytes;

  return typeof used === "number" && typeof max === "number" && max > 0
    ? used / max
    : 0;
};

export const isTelemetryIngestRefusalSignal: (
  value: unknown,
) => value is TelemetryIngestRefusalSignal = (
  value: unknown,
): value is TelemetryIngestRefusalSignal => {
  return (
    typeof value === "string" &&
    (Object.values(TelemetryIngestRefusalSignal) as Array<string>).includes(
      value,
    )
  );
};

export default class TelemetryIngestRefusalsUtil {
  /*
   * A snapshot as a process wrote it, read strictly: anything else - a
   * value another release wrote in another shape, or not JSON at all - is
   * null, and says nothing. A refusal in it that cannot be read is left out.
   * This release's own fields may be missing, as from a Node release's
   * process: it refuses none of those. A refusal for the buffer is read with
   * the line it is past.
   */
  public static parseSnapshot(
    value: unknown,
  ): TelemetryIngestRefusalsSnapshot | null {
    let parsed: unknown = value;

    if (typeof value === "string") {
      try {
        parsed = JSON.parse(value);
      } catch {
        return null;
      }
    }

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return null;
    }

    const row: Record<string, unknown> = parsed as Record<string, unknown>;
    const processName: unknown = row["process"];

    if (
      typeof processName !== "string" ||
      !processName.trim() ||
      processName.length > MAX_PROCESS_NAME_LENGTH ||
      typeof row["readAt"] !== "number" ||
      !Number.isFinite(row["readAt"]) ||
      !isWholeCount(row["projectQueueLimit"]) ||
      !isWholeCount(row["valkeyMemoryLimitPercent"]) ||
      typeof row["isRefusingAll"] !== "boolean" ||
      !Array.isArray(row["projects"])
    ) {
      return null;
    }

    const projects: Array<TelemetryIngestRefusedProjectSnapshot> = [];

    for (const entry of (row["projects"] as Array<unknown>).slice(
      0,
      TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS,
    )) {
      const project: Record<string, unknown> | null =
        entry && typeof entry === "object" && !Array.isArray(entry)
          ? (entry as Record<string, unknown>)
          : null;

      if (
        !project ||
        typeof project["projectId"] !== "string" ||
        !PROJECT_ID_PATTERN.test(project["projectId"]) ||
        !isTelemetryIngestRefusalSignal(project["signal"]) ||
        typeof project["estimatedQueuedBatches"] !== "number" ||
        !Number.isFinite(project["estimatedQueuedBatches"]) ||
        project["estimatedQueuedBatches"] < 0
      ) {
        continue;
      }

      projects.push({
        projectId: project["projectId"].toLowerCase(),
        signal: project["signal"],
        estimatedQueuedBatches: Math.round(project["estimatedQueuedBatches"]),
      });
    }

    const walHighWaterPercent: number = readPercent(row["walHighWaterPercent"]);
    const walProjectSharePercent: number = readPercent(
      row["walProjectSharePercent"],
    );

    return {
      process: processName,
      readAt: row["readAt"] as number,
      projectQueueLimit: row["projectQueueLimit"] as number,
      valkeyMemoryLimitPercent: row["valkeyMemoryLimitPercent"] as number,
      isRefusingAll: row["isRefusingAll"] as boolean,
      usedMemoryInBytes: readBytes(row["usedMemoryInBytes"]),
      maxMemoryInBytes: readBytes(row["maxMemoryInBytes"]),
      isQueueValkeySeparate: row["isQueueValkeySeparate"] === true,
      projects: projects,
      walHighWaterPercent: walHighWaterPercent,
      walReleasePercent: readPercent(row["walReleasePercent"]),
      walProjectSharePercent: walProjectSharePercent,
      isRefusingAllForWal:
        row["isRefusingAllForWal"] === true && walHighWaterPercent > 0,
      walUsedBytes: readBytes(row["walUsedBytes"]),
      walMaxBytes: readBytes(row["walMaxBytes"]),
      walProjects: readWalProjects(row["walProjects"], walProjectSharePercent),
      isRefusingAllForClickhouse: row["isRefusingAllForClickhouse"] === true,
    };
  }

  // Whether a snapshot refuses anything: one that refuses nothing is not written.
  public static isRefusingAnything(
    snapshot: TelemetryIngestRefusalsSnapshot,
  ): boolean {
    return (
      snapshot.isRefusingAll ||
      snapshot.projects.length > 0 ||
      snapshot.isRefusingAllForWal === true ||
      (snapshot.walProjects || []).length > 0 ||
      snapshot.isRefusingAllForClickhouse === true
    );
  }

  /*
   * Every process's snapshot added up: every project refused while any
   * process refuses everyone's, and each project's signal once, with the
   * most any process estimates waiting, the most waiting first. Likewise for
   * the buffers (#15526): every host whose process refuses everyone's for
   * its buffer, with the fullest buffer, and each project refused for
   * holding most of one once, with the largest share any process says.
   * Names are left for the reader to fill in.
   */
  public static merge(data: {
    snapshots: Array<TelemetryIngestRefusalsSnapshot>;
    valkeyMemoryLimitPercent: number;
    projectQueueLimit: number;
  }): TelemetryIngestRefusals {
    let refusingAll: TelemetryIngestRefusingAll | null = null;
    let refusingAllShare: number = -1;
    const projects: Map<string, TelemetryIngestRefusedProject> = new Map();
    const walHosts: Array<string> = [];
    let fullestWal: TelemetryIngestRefusalsSnapshot | null = null;
    let fullestWalShare: number = -1;
    const walProjects: Map<string, TelemetryIngestWalRefusedProject> =
      new Map();
    let isRefusingAllForClickhouse: boolean = false;

    for (const snapshot of data.snapshots) {
      isRefusingAllForClickhouse =
        isRefusingAllForClickhouse ||
        snapshot.isRefusingAllForClickhouse === true;

      if (snapshot.isRefusingAllForWal === true) {
        const host: string = hostOf(snapshot.process);

        if (!walHosts.includes(host)) {
          walHosts.push(host);
        }

        const share: number = walShareOf(snapshot);

        if (share > fullestWalShare) {
          fullestWalShare = share;
          fullestWal = snapshot;
        }
      }

      for (const project of snapshot.walProjects || []) {
        const existing: TelemetryIngestWalRefusedProject | undefined =
          walProjects.get(project.projectId);

        if (!existing || project.sharePercent > existing.sharePercent) {
          walProjects.set(project.projectId, {
            projectId: project.projectId,
            projectName: null,
            sharePercent: project.sharePercent,
            shareLimitPercent: snapshot.walProjectSharePercent || 0,
          });
        }
      }

      if (snapshot.isRefusingAll) {
        // The fullest reading of the Valkey any process refuses by.
        const share: number =
          snapshot.usedMemoryInBytes !== null &&
          snapshot.maxMemoryInBytes !== null &&
          snapshot.maxMemoryInBytes > 0
            ? snapshot.usedMemoryInBytes / snapshot.maxMemoryInBytes
            : 0;

        if (share > refusingAllShare) {
          refusingAllShare = share;
          refusingAll = {
            usedMemoryInBytes: snapshot.usedMemoryInBytes,
            maxMemoryInBytes: snapshot.maxMemoryInBytes,
            valkeyMemoryLimitPercent: snapshot.valkeyMemoryLimitPercent,
            isQueueValkeySeparate: snapshot.isQueueValkeySeparate,
          };
        }
      }

      for (const project of snapshot.projects) {
        const key: string = `${project.projectId}:${project.signal}`;
        const existing: TelemetryIngestRefusedProject | undefined =
          projects.get(key);

        if (
          !existing ||
          project.estimatedQueuedBatches > existing.estimatedQueuedBatches
        ) {
          projects.set(key, {
            projectId: project.projectId,
            projectName: existing?.projectName || null,
            signal: project.signal,
            estimatedQueuedBatches: project.estimatedQueuedBatches,
            projectQueueLimit: snapshot.projectQueueLimit,
          });
        }
      }
    }

    // In code-unit order, as the server sorts them.
    const inOrder: (left: string, right: string) => number = (
      left: string,
      right: string,
    ): number => {
      return left < right ? -1 : left > right ? 1 : 0;
    };
    const fullest: TelemetryIngestRefusalsSnapshot | null = fullestWal;

    return {
      valkeyMemoryLimitPercent: data.valkeyMemoryLimitPercent,
      projectQueueLimit: data.projectQueueLimit,
      isRead: true,
      refusingAll: refusingAll,
      projects: Array.from(projects.values()).sort(
        (
          left: TelemetryIngestRefusedProject,
          right: TelemetryIngestRefusedProject,
        ): number => {
          return (
            right.estimatedQueuedBatches - left.estimatedQueuedBatches ||
            left.projectId.localeCompare(right.projectId) ||
            left.signal.localeCompare(right.signal)
          );
        },
      ),
      refusingAllForWal: fullest
        ? {
            hosts: walHosts.sort(inOrder),
            usedBytes: fullest.walUsedBytes ?? null,
            maxBytes: fullest.walMaxBytes ?? null,
            highWaterPercent: fullest.walHighWaterPercent || 0,
            releasePercent: fullest.walReleasePercent || 0,
          }
        : null,
      walProjects: Array.from(walProjects.values()).sort(
        (
          left: TelemetryIngestWalRefusedProject,
          right: TelemetryIngestWalRefusedProject,
        ): number => {
          return (
            right.sharePercent - left.sharePercent ||
            inOrder(left.projectId, right.projectId)
          );
        },
      ),
      isRefusingAllForClickhouse: isRefusingAllForClickhouse,
    };
  }

  // What could not be read: the limits, and nothing said of the processes.
  public static unread(data: {
    valkeyMemoryLimitPercent: number;
    projectQueueLimit: number;
  }): TelemetryIngestRefusals {
    return {
      valkeyMemoryLimitPercent: data.valkeyMemoryLimitPercent,
      projectQueueLimit: data.projectQueueLimit,
      isRead: false,
      refusingAll: null,
      projects: [],
      refusingAllForWal: null,
      walProjects: [],
      isRefusingAllForClickhouse: false,
    };
  }
}
