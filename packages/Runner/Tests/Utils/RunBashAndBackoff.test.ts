import { describe, expect, test } from "@jest/globals";
import { runBash, BashRunResult } from "../../Utils/RunBash";
import {
  computeNextPollDelayMs,
  MAX_IDLE_POLL_INTERVAL_MS,
  MAX_POLL_BACKOFF_MS,
} from "../../Jobs/PollRunbookWork";
import { computeCodeFixSleepMs } from "../../Jobs/PollCodeFixWork";

function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

describe("RunBash process-group timeout cleanup", () => {
  test("kills orphaned descendant processes in the process group on timeout", async () => {
    const result: BashRunResult = await runBash({
      script: "sleep 30 & echo CHILD_PID=$!; wait",
      timeoutInMs: 250,
    });

    expect(result.success).toBe(false);
    expect(result.errorMessage).toContain("Killed (timeout 250ms)");

    const match: RegExpMatchArray | null =
      result.output.match(/CHILD_PID=(\d+)/);
    expect(match).not.toBeNull();

    const childPid: number = parseInt(match![1]!, 10);
    // Allow brief OS reap time before asserting child process is gone.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 100);
    });
    expect(isProcessAlive(childPid)).toBe(false);
  });
});

describe("PollRunbookWork backoff, jitter, and Retry-After", () => {
  test("honors Retry-After floor with positive jitter", () => {
    const delayMin: number = computeNextPollDelayMs({
      baseIntervalMs: 5_000,
      consecutiveFailures: 1,
      consecutiveEmptyPolls: 0,
      retryAfterSeconds: 45,
      random: () => {
        return 0;
      },
    });
    const delayMax: number = computeNextPollDelayMs({
      baseIntervalMs: 5_000,
      consecutiveFailures: 1,
      consecutiveEmptyPolls: 0,
      retryAfterSeconds: 45,
      random: () => {
        return 1;
      },
    });

    expect(delayMin).toBe(45_000);
    expect(delayMax).toBe(50_000);
  });

  test("backs off exponentially on consecutive failures up to cap", () => {
    const delay2: number = computeNextPollDelayMs({
      baseIntervalMs: 5_000,
      consecutiveFailures: 2,
      consecutiveEmptyPolls: 0,
      random: () => {
        return 0.5;
      },
    });
    const delay10: number = computeNextPollDelayMs({
      baseIntervalMs: 5_000,
      consecutiveFailures: 10,
      consecutiveEmptyPolls: 0,
      random: () => {
        return 0.5;
      },
    });

    expect(delay2).toBe(10_000);
    expect(delay10).toBe(MAX_POLL_BACKOFF_MS);
  });

  test("gently backs off after consecutive empty polls up to idle cap", () => {
    const idleDelay: number = computeNextPollDelayMs({
      baseIntervalMs: 5_000,
      consecutiveFailures: 0,
      consecutiveEmptyPolls: 10,
      random: () => {
        return 0.5;
      },
    });

    expect(idleDelay).toBe(MAX_IDLE_POLL_INTERVAL_MS);
  });
});

describe("PollCodeFixWork backoff, jitter, and Retry-After", () => {
  test("honors Retry-After header and backs off exponentially on failures", () => {
    const retryAfterDelay: number = computeCodeFixSleepMs({
      consecutiveFailures: 1,
      retryAfterHeader: "120",
      baseSleepMs: 60_000,
      random: () => {
        return 0;
      },
    });
    expect(retryAfterDelay).toBe(120_000);

    const failureDelay: number = computeCodeFixSleepMs({
      consecutiveFailures: 3,
      baseSleepMs: 60_000,
      random: () => {
        return 0.5;
      },
    });
    expect(failureDelay).toBe(240_000);
  });
});
