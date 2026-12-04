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
}

// Every project's bulk telemetry refused, with the Valkey memory it is refused for.
export interface TelemetryIngestRefusingAll {
  usedMemoryInBytes: number | null;
  maxMemoryInBytes: number | null;
  valkeyMemoryLimitPercent: number;
  isQueueValkeySeparate: boolean;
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
}

// The most refusals one snapshot is read with: a sample of the queue names far fewer.
export const TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS: number = 500;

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
    };
  }

  // Whether a snapshot refuses anything: one that refuses nothing is not written.
  public static isRefusingAnything(
    snapshot: TelemetryIngestRefusalsSnapshot,
  ): boolean {
    return snapshot.isRefusingAll || snapshot.projects.length > 0;
  }

  /*
   * Every process's snapshot added up: every project refused while any
   * process refuses everyone's, and each project's signal once, with the
   * most any process estimates waiting, the most waiting first. Names are
   * left for the reader to fill in.
   */
  public static merge(data: {
    snapshots: Array<TelemetryIngestRefusalsSnapshot>;
    valkeyMemoryLimitPercent: number;
    projectQueueLimit: number;
  }): TelemetryIngestRefusals {
    let refusingAll: TelemetryIngestRefusingAll | null = null;
    let refusingAllShare: number = -1;
    const projects: Map<string, TelemetryIngestRefusedProject> = new Map();

    for (const snapshot of data.snapshots) {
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
    };
  }
}
