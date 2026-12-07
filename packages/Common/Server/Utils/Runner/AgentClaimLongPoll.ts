import {
  PendingJobHintScope,
  PendingJobWatch,
  Service as RunnerJobServiceClass,
} from "../../Services/RunnerJobService";
import GracefulShutdown from "../GracefulShutdown";

/*
 * AN AI AGENT'S CLAIM THAT WAITS FOR WORK (#12448).
 *
 * The Kubernetes and resource AI agents asked OneUptime for a job every 3
 * seconds, and almost every answer was "none": about 20 requests a minute
 * from every installed agent, each a TLS request and a Postgres read. An
 * agent now asks with `waitSeconds`, and the server holds the claim until a
 * job is enqueued for it (RunnerJobService.watchPendingJobs, woken through
 * Valkey Pub/Sub on whichever server the job was enqueued) or the wait is
 * over, then answers `{ job: null, pollAfterSeconds: 0 }`: ask again now. An
 * idle agent makes about 2 claims a minute, and a job is handed out the
 * moment it is enqueued instead of up to 3 seconds later.
 *
 * Agents that send no waitSeconds (every agent released before this) get
 * the answer at once, exactly as before.
 *
 * MAX_AGENT_CLAIM_WAIT_SECONDS keeps a held claim well inside the timeouts
 * of what sits between an agent and OneUptime: OneUptime's own nginx and
 * ingress-nginx read for 60 seconds, as do the usual cloud load balancers,
 * and Node's own request timeout is longer. An agent whose claims are cut
 * sooner by a proxy asks for less (the agents' JobLoop).
 */
export const MAX_AGENT_CLAIM_WAIT_SECONDS: number = 25;

/*
 * One look for a job, as a claim made it before it could wait: the idle
 * hint, the claim from Postgres, and the checks of the claimed job.
 */
export interface AgentClaimAttempt<T> {
  // The job to hand out, or null when there is none.
  job: T | null;
  /*
   * A job was claimed but could not be handed out (it was failed): look
   * again at once, as another may be pending behind it.
   */
  lookAgain?: boolean | undefined;
}

// What a claim's answer carries besides the job.
export interface AgentClaimAnswer<T> {
  job: T | null;
  // The claim asked to wait (waitSeconds): tell the agent to ask again now.
  waited: boolean;
}

export default class AgentClaimLongPoll {
  /*
   * How long a claim may wait for work: the body's waitSeconds, whole
   * seconds, at most MAX_AGENT_CLAIM_WAIT_SECONDS; 0 (answer at once) when
   * it is missing or makes no sense.
   */
  public static readWaitSeconds(body: unknown): number {
    const value: unknown =
      body && typeof body === "object" && !Array.isArray(body)
        ? (body as Record<string, unknown>)["waitSeconds"]
        : undefined;

    if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
      return 0;
    }

    return Math.min(Math.floor(value), MAX_AGENT_CLAIM_WAIT_SECONDS);
  }

  /*
   * A signal that aborts when the agent goes away before its claim is
   * answered (its connection closed), so the claim stops waiting and never
   * takes a job nobody will receive.
   */
  public static abortWhenClientLeaves(res: {
    on: (event: "close", listener: () => void) => unknown;
    writableFinished: boolean;
  }): AbortSignal {
    const controller: AbortController = new AbortController();

    res.on("close", (): void => {
      if (!res.writableFinished) {
        controller.abort();
      }
    });

    return controller.signal;
  }

  /*
   * Look for a job, and with waitSeconds, keep looking each time one is
   * enqueued for the scope until the wait is over. The watch is made before
   * the first look, so a job enqueued while that look runs still wakes it.
   */
  public static async claim<T>(data: {
    scope: PendingJobHintScope;
    waitSeconds: number;
    signal?: AbortSignal | undefined;
    claimOnce: () => Promise<AgentClaimAttempt<T>>;
  }): Promise<AgentClaimAnswer<T>> {
    const waitSeconds: number = Math.max(
      0,
      Math.min(data.waitSeconds, MAX_AGENT_CLAIM_WAIT_SECONDS),
    );
    const waited: boolean = waitSeconds > 0;
    const deadlineMs: number = Date.now() + waitSeconds * 1000;
    const watch: PendingJobWatch | null = waited
      ? await RunnerJobServiceClass.watchPendingJobs(data.scope)
      : null;

    try {
      for (;;) {
        if (data.signal?.aborted) {
          return { job: null, waited };
        }

        const attempt: AgentClaimAttempt<T> = await data.claimOnce();

        if (attempt.job) {
          return { job: attempt.job, waited };
        }

        const remainingMs: number = deadlineMs - Date.now();

        if (!watch || remainingMs <= 0) {
          return { job: null, waited };
        }

        if (attempt.lookAgain) {
          continue;
        }

        const lookAgain: boolean = await watch.wait(remainingMs, data.signal);

        if (!lookAgain) {
          return { job: null, waited };
        }
      }
    } finally {
      watch?.close();
    }
  }

  /*
   * Once the server is shutting down, the agent's connection is closed after
   * the answer. Kept alive, it would hold up the HTTP server's close, which
   * waits for every open connection, until the shutdown handler times out;
   * the agent's next claim then reaches a server that is not stopping.
   */
  public static closeConnectionWhenShuttingDown(res: {
    setHeader: (name: string, value: string) => unknown;
  }): void {
    if (
      RunnerJobServiceClass.arePendingJobWatchesReleased() ||
      GracefulShutdown.isInProgress()
    ) {
      res.setHeader("Connection", "close");
    }
  }

  // The answer's body: the job, or none and, after a wait, to ask again now.
  public static toResponseBody<W>(data: { job: W | null; waited: boolean }): {
    job: W | null;
    pollAfterSeconds?: number;
  } {
    if (data.job) {
      return { job: data.job };
    }

    return data.waited ? { job: null, pollAfterSeconds: 0 } : { job: null };
  }
}
