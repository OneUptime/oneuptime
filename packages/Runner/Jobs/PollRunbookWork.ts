import { MAX_CONCURRENT_JOBS, POLL_INTERVAL_MS } from "../Config";
import AgentClient, { ClaimedJob } from "../Services/RunnerClient";
import Executor from "../Services/RunbookExecutor";
import RunnerCapabilities, {
  RunnerCapabilitySet,
} from "../Utils/RunnerCapabilities";
import logger from "Common/Server/Utils/Logger";

export const MAX_POLL_BACKOFF_MS: number = 60_000;
export const MAX_IDLE_POLL_INTERVAL_MS: number = 15_000;
export const MAX_RETRY_AFTER_MS: number = 300_000;
const IDLE_BACKOFF_THRESHOLD: number = 3;

export function computeNextPollDelayMs(data: {
  baseIntervalMs: number;
  consecutiveFailures: number;
  consecutiveEmptyPolls: number;
  retryAfterSeconds?: number | null | undefined;
  random?: (() => number) | undefined;
}): number {
  const rand: number = Math.min(1, Math.max(0, (data.random || Math.random)()));
  const baseMs: number = Math.max(100, data.baseIntervalMs);

  if (data.consecutiveFailures > 0) {
    const retryAfterMs: number =
      typeof data.retryAfterSeconds === "number" &&
      Number.isFinite(data.retryAfterSeconds) &&
      data.retryAfterSeconds > 0
        ? Math.min(Math.ceil(data.retryAfterSeconds * 1000), MAX_RETRY_AFTER_MS)
        : 0;

    if (retryAfterMs > 0) {
      // Honor server Retry-After floor plus positive jitter to spread herds.
      const spreadMs: number = Math.round(
        rand * Math.min(retryAfterMs * 0.25, 5_000),
      );
      return retryAfterMs + spreadMs;
    }

    if (data.consecutiveFailures === 1) {
      // First transient failure retries within base interval with mild jitter.
      return Math.max(100, Math.round(baseMs * (0.85 + rand * 0.15)));
    }

    const expMs: number = Math.min(
      baseMs * Math.pow(2, data.consecutiveFailures - 1),
      MAX_POLL_BACKOFF_MS,
    );
    return Math.max(100, Math.round(expMs * (0.75 + rand * 0.5)));
  }

  if (data.consecutiveEmptyPolls >= IDLE_BACKOFF_THRESHOLD) {
    const idleStep: number =
      data.consecutiveEmptyPolls - IDLE_BACKOFF_THRESHOLD + 1;
    const idleTargetMs: number = Math.min(
      baseMs * (1 + idleStep * 0.5),
      Math.max(baseMs, MAX_IDLE_POLL_INTERVAL_MS),
    );
    return Math.max(100, Math.round(idleTargetMs * (0.85 + rand * 0.3)));
  }

  // Steady-state poll with mild negative jitter so fleets de-synchronize.
  return Math.max(100, Math.round(baseMs * (0.85 + rand * 0.15)));
}

export default function startPolling(): void {
  const state: {
    inFlight: number;
    stopped: boolean;
    polling: boolean;
    consecutiveFailures: number;
    consecutiveEmptyPolls: number;
    lastRetryAfterSeconds: number | null;
    timer: ReturnType<typeof setTimeout> | null;
  } = {
    inFlight: 0,
    stopped: false,
    polling: false,
    consecutiveFailures: 0,
    consecutiveEmptyPolls: 0,
    lastRetryAfterSeconds: null,
    timer: null,
  };

  const handleExecutorError: (err: unknown) => void = (err: unknown): void => {
    logger.error("Executor crashed");
    logger.error(err);
  };

  const decrementInFlight: () => void = (): void => {
    state.inFlight--;
  };

  const launch: (job: ClaimedJob) => void = (job: ClaimedJob): void => {
    state.inFlight++;
    Executor.executeAndReport(job)
      .catch(handleExecutorError)
      .finally(decrementInFlight);
  };

  const scheduleNext: () => void = (): void => {
    if (state.stopped || state.timer) {
      return;
    }

    const delayMs: number = computeNextPollDelayMs({
      baseIntervalMs: POLL_INTERVAL_MS,
      consecutiveFailures: state.consecutiveFailures,
      consecutiveEmptyPolls: state.consecutiveEmptyPolls,
      retryAfterSeconds: state.lastRetryAfterSeconds,
    });

    state.timer = setTimeout(() => {
      state.timer = null;
      runTick();
    }, delayMs);
  };

  const tick: () => Promise<void> = async (): Promise<void> => {
    if (state.stopped || state.polling) {
      return;
    }

    state.polling = true;
    try {
      /*
       * Read on every tick, not once at boot: the dashboard is the control
       * plane for capabilities and the heartbeat adopts changes as they happen,
       * so revoking runbook execution stops this loop claiming within a
       * heartbeat — and granting it starts claiming without a restart. Claims
       * already in flight are left to finish and report.
       *
       * AI command jobs travel through the same claim endpoint, so either
       * capability keeps the loop polling; the server decides which job
       * origins this Runner's grants entitle it to, and the executor re-checks
       * the local capability per job.
       */
      const capabilities: RunnerCapabilitySet = RunnerCapabilities.resolve();
      if (!capabilities.canRunRunbooks && !capabilities.canRunAiCommands) {
        state.consecutiveFailures = 0;
        state.consecutiveEmptyPolls = 0;
        state.lastRetryAfterSeconds = null;
        return;
      }

      let claimedInTick: number = 0;
      let hadError: boolean = false;
      state.lastRetryAfterSeconds = null;

      while (state.inFlight < MAX_CONCURRENT_JOBS) {
        let job: ClaimedJob | null = null;
        try {
          job = await AgentClient.claimNextJob();
        } catch (err) {
          hadError = true;
          state.consecutiveFailures++;
          state.consecutiveEmptyPolls = 0;
          const maybeRetryAfter: unknown =
            err && typeof err === "object"
              ? (err as { retryAfterSeconds?: unknown }).retryAfterSeconds
              : null;
          state.lastRetryAfterSeconds =
            typeof maybeRetryAfter === "number" &&
            Number.isFinite(maybeRetryAfter) &&
            maybeRetryAfter > 0
              ? maybeRetryAfter
              : null;
          logger.warn(
            `claim-next-job error: ${
              err instanceof Error ? err.message : String(err)
            }`,
          );
          break;
        }

        if (!job) {
          break;
        }

        claimedInTick++;
        launch(job);
      }

      if (!hadError) {
        state.consecutiveFailures = 0;
        if (claimedInTick > 0 || state.inFlight >= MAX_CONCURRENT_JOBS) {
          state.consecutiveEmptyPolls = 0;
        } else {
          state.consecutiveEmptyPolls++;
        }
      }
    } finally {
      state.polling = false;
    }
  };

  const runTick: () => void = (): void => {
    tick()
      .catch((err: unknown) => {
        logger.error("Poll tick failed");
        logger.error(err);
      })
      .finally(() => {
        scheduleNext();
      });
  };

  // Initial tick on startup, then single-flight recursive scheduling.
  runTick();

  const shutdown: () => void = (): void => {
    state.stopped = true;
    if (state.timer) {
      clearTimeout(state.timer);
      state.timer = null;
    }
  };
  process.once("SIGINT", shutdown);
  process.once("SIGTERM", shutdown);
}
