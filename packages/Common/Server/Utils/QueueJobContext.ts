import { AsyncLocalStorage } from "async_hooks";
import JobDeadline from "./JobDeadline";

/*
 * PER-JOB DIAGNOSTIC CONTEXT & PROGRESS BREADCRUMBS (#13007).
 *
 * When a background queue job times out, Node's setTimeout callback used to
 * reject with a bare "Job Timeout" and a 3-line timer stack trace, leaving
 * operators with zero visibility into how long the job waited in queue, how
 * long it ran, what its configured timeout was, or which step / domain /
 * record it was working on when the timer fired.
 *
 * QueueWorker.getWorker runs every job inside QueueJobContext.runWithJob so
 * both QueueWorker itself (start, deadline reached, grace expired, failure)
 * and job handlers / shared services can record lightweight phase & progress
 * breadcrumbs. Breadcrumbs are kept in an in-memory ring buffer (so timeout
 * error messages always name the last active step and how long it was stuck)
 * and mirrored best-effort to BullMQ's job.log() (strictly bounded so a hot
 * loop can never bloat Valkey), where the Admin Dashboard Failed Jobs modal
 * and support bundle read them.
 */

export interface LoggableQueueJob {
  id?: string | undefined;
  name?: string | undefined;
  timestamp?: number | undefined;
  delay?: number | undefined;
  attemptsMade?: number | undefined;
  log?: ((logRow: string) => Promise<number>) | undefined;
}

export interface QueueJobContextSnapshot {
  queueName: string;
  jobName: string;
  jobId: string;
  startedAtMs: number;
  waitMs: number | null;
  elapsedMs: number;
  attemptsMade: number;
  timeoutMs: number | null;
  currentPhase: string | null;
  phaseElapsedMs: number | null;
  recentLogs: Array<string>;
}

interface QueueJobContextState {
  queueName: string;
  jobName: string;
  jobId: string;
  job?: LoggableQueueJob | undefined;
  startedAtMs: number;
  waitMs: number | null;
  attemptsMade: number;
  timeoutMs: number | null;
  deadline: JobDeadline | null;
  currentPhase: string | null;
  phaseStartedAtMs: number | null;
  recentLogs: Array<string>;
  writtenLogCount: number;
  truncationNoted: boolean;
}

const MAX_RECENT_LOGS: number = 50;
const MAX_REDIS_LOG_LINES: number = 50;
const MAX_LOG_LINE_LENGTH: number = 400;

export default class QueueJobContext {
  private static readonly storage: AsyncLocalStorage<QueueJobContextState> =
    new AsyncLocalStorage<QueueJobContextState>();

  public static runWithJob<T>(
    data: {
      queueName: string;
      job: LoggableQueueJob;
      startedAtMs?: number | undefined;
    },
    fn: () => Promise<T>,
  ): Promise<T> {
    const startedAtMs: number = data.startedAtMs ?? Date.now();
    const waitMs: number | null = QueueJobContext.computeWaitMs(
      data.job,
      startedAtMs,
    );

    const state: QueueJobContextState = {
      queueName: data.queueName,
      jobName: data.job.name || "unknown",
      jobId: data.job.id !== undefined ? String(data.job.id) : "unknown",
      job: data.job,
      startedAtMs,
      waitMs,
      attemptsMade:
        typeof data.job.attemptsMade === "number" ? data.job.attemptsMade : 0,
      timeoutMs: null,
      deadline: null,
      currentPhase: null,
      phaseStartedAtMs: null,
      recentLogs: [],
      writtenLogCount: 0,
      truncationNoted: false,
    };

    return QueueJobContext.storage.run(state, fn);
  }

  /*
   * Runs inside a fresh context only if none is active already (e.g., when
   * runWorkerJob is invoked directly outside QueueWorker.getWorker).
   */
  public static runIfAbsent<T>(
    data: {
      queueName: string;
      job: LoggableQueueJob;
      startedAtMs?: number | undefined;
    },
    fn: () => Promise<T>,
  ): Promise<T> {
    if (QueueJobContext.storage.getStore()) {
      return fn();
    }

    return QueueJobContext.runWithJob(data, fn);
  }

  public static isActive(): boolean {
    return QueueJobContext.storage.getStore() !== undefined;
  }

  public static getCurrent(nowMs: number = Date.now()): QueueJobContextSnapshot | null {
    const state: QueueJobContextState | undefined =
      QueueJobContext.storage.getStore();

    if (!state) {
      return null;
    }

    return {
      queueName: state.queueName,
      jobName: state.jobName,
      jobId: state.jobId,
      startedAtMs: state.startedAtMs,
      waitMs: state.waitMs,
      elapsedMs: Math.max(0, nowMs - state.startedAtMs),
      attemptsMade: state.attemptsMade,
      timeoutMs: state.timeoutMs,
      currentPhase: state.currentPhase,
      phaseElapsedMs:
        state.phaseStartedAtMs !== null
          ? Math.max(0, nowMs - state.phaseStartedAtMs)
          : null,
      recentLogs: [...state.recentLogs],
    };
  }

  public static getCurrentDeadline(): JobDeadline | null {
    return QueueJobContext.storage.getStore()?.deadline ?? null;
  }

  public static setTimeoutContext(data: {
    timeoutMs: number;
    deadline: JobDeadline;
  }): void {
    const state: QueueJobContextState | undefined =
      QueueJobContext.storage.getStore();

    if (!state) {
      return;
    }

    state.timeoutMs = data.timeoutMs;
    state.deadline = data.deadline;
  }

  public static setPhase(
    phase: string,
    options?: { log?: boolean | undefined },
  ): void {
    const state: QueueJobContextState | undefined =
      QueueJobContext.storage.getStore();

    if (!state) {
      return;
    }

    const sanitized: string = QueueJobContext.sanitizeLine(phase);

    if (!sanitized) {
      return;
    }

    state.currentPhase = sanitized;
    state.phaseStartedAtMs = Date.now();

    if (options?.log !== false) {
      QueueJobContext.appendLog(state, sanitized);
    }
  }

  public static log(message: string): void {
    const state: QueueJobContextState | undefined =
      QueueJobContext.storage.getStore();

    if (!state) {
      return;
    }

    const sanitized: string = QueueJobContext.sanitizeLine(message);

    if (!sanitized) {
      return;
    }

    QueueJobContext.appendLog(state, sanitized);
  }

  public static formatDuration(durationMs: number): string {
    const safeMs: number = Math.max(0, Math.round(durationMs));

    if (safeMs < 1000) {
      return `${safeMs}ms`;
    }

    const totalSeconds: number = Math.round(safeMs / 1000);

    if (totalSeconds < 60) {
      return `${totalSeconds}s`;
    }

    const totalMinutes: number = Math.floor(totalSeconds / 60);
    const remainingSeconds: number = totalSeconds % 60;

    if (totalMinutes < 60) {
      return remainingSeconds === 0
        ? `${totalMinutes}m`
        : `${totalMinutes}m ${remainingSeconds}s`;
    }

    const hours: number = Math.floor(totalMinutes / 60);
    const remainingMinutes: number = totalMinutes % 60;

    return remainingMinutes === 0
      ? `${hours}h`
      : `${hours}h ${remainingMinutes}m`;
  }

  /*
   * Builds a human-readable, diagnostic timeout message containing the job
   * name, configured limit, actual elapsed time, queue wait time (when
   * noticeable), and the last recorded execution phase with how long it had
   * been running.
   */
  public static buildTimeoutMessage(data: {
    timeoutInMS: number;
    jobName?: string | undefined;
    nowMs?: number | undefined;
  }): string {
    const nowMs: number = data.nowMs ?? Date.now();
    const snapshot: QueueJobContextSnapshot | null =
      QueueJobContext.getCurrent(nowMs);
    const jobName: string | undefined = snapshot?.jobName || data.jobName;

    if (!jobName) {
      return "Job Timeout";
    }

    const limitLabel: string = QueueJobContext.formatDuration(data.timeoutInMS);
    const details: Array<string> = [];

    if (snapshot) {
      details.push(`ran ${QueueJobContext.formatDuration(snapshot.elapsedMs)}`);

      if (snapshot.waitMs !== null && snapshot.waitMs >= 1000) {
        details.push(
          `waited ${QueueJobContext.formatDuration(snapshot.waitMs)} in queue`,
        );
      }
    }

    const detailSuffix: string =
      details.length > 0 ? ` (${details.join(", ")})` : "";

    let message: string = `Job Timeout: "${jobName}" exceeded its ${limitLabel} limit${detailSuffix}.`;

    if (snapshot?.currentPhase) {
      const phaseDuration: string =
        snapshot.phaseElapsedMs !== null && snapshot.phaseElapsedMs >= 1000
          ? ` (active for ${QueueJobContext.formatDuration(snapshot.phaseElapsedMs)})`
          : "";
      message += ` Last step: ${snapshot.currentPhase}${phaseDuration}.`;
    }

    return message;
  }

  private static computeWaitMs(
    job: LoggableQueueJob,
    startedAtMs: number,
  ): number | null {
    if (typeof job.timestamp !== "number" || job.timestamp <= 0) {
      return null;
    }

    const delayMs: number =
      typeof job.delay === "number" && Number.isFinite(job.delay)
        ? Math.max(0, job.delay)
        : 0;

    return Math.max(0, startedAtMs - (job.timestamp + delayMs));
  }

  private static sanitizeLine(raw: string): string {
    const collapsed: string = String(raw || "")
      .replace(/[\r\n]+/g, " ")
      .trim();

    if (collapsed.length <= MAX_LOG_LINE_LENGTH) {
      return collapsed;
    }

    return `${collapsed.substring(0, MAX_LOG_LINE_LENGTH)}...`;
  }

  private static appendLog(
    state: QueueJobContextState,
    sanitizedMessage: string,
  ): void {
    const elapsedMs: number = Math.max(0, Date.now() - state.startedAtMs);
    const formatted: string = `[+${QueueJobContext.formatDuration(elapsedMs)}] ${sanitizedMessage}`;

    state.recentLogs.push(formatted);
    if (state.recentLogs.length > MAX_RECENT_LOGS) {
      state.recentLogs.shift();
    }

    const job: LoggableQueueJob | undefined = state.job;

    if (!job || typeof job.log !== "function") {
      return;
    }

    if (state.writtenLogCount >= MAX_REDIS_LOG_LINES) {
      if (!state.truncationNoted) {
        state.truncationNoted = true;
        QueueJobContext.writeToJobLogBestEffort(
          job,
          `[+${QueueJobContext.formatDuration(elapsedMs)}] Additional log lines omitted (limit of ${MAX_REDIS_LOG_LINES} reached).`,
        );
      }

      return;
    }

    state.writtenLogCount += 1;
    QueueJobContext.writeToJobLogBestEffort(job, formatted);
  }

  private static writeToJobLogBestEffort(
    job: LoggableQueueJob,
    line: string,
  ): void {
    try {
      const result: unknown = job.log?.(line);
      if (
        result &&
        typeof (result as Promise<unknown>).catch === "function"
      ) {
        (result as Promise<unknown>).catch(() => {
          // Per-job diagnostic logging must never disrupt job execution.
        });
      }
    } catch {
      // Per-job diagnostic logging must never disrupt job execution.
    }
  }
}
