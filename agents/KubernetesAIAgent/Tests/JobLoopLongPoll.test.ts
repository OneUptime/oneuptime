import {
  CapturedLogs,
  captureLogs,
  eventually,
  realSleep,
  recordingSleep,
  testConfig,
} from "./Helpers/TestSupport";
import assert from "assert";
import fs from "fs";
import http from "http";
import { AddressInfo } from "net";
import {
  after,
  afterEach,
  before,
  beforeEach,
  describe,
  mock,
  test,
} from "node:test";
import AgentStatus from "../AgentStatus";
import {
  CLAIM_WAIT_ENV,
  DEFAULT_CLAIM_WAIT_SECONDS,
  MAX_CLAIM_WAIT_SECONDS,
  parseClaimWaitSeconds,
} from "../Config";
import IngestClient, {
  AgentCredentials,
  IngestResponse,
  RequestOptions,
} from "../IngestClient";
import JobLoop, {
  CLAIM_WAIT_RETRY_FULL_AFTER_MS,
  MAX_POLL_AFTER_SECONDS,
  MIN_CLAIM_WAIT_SECONDS,
  getNextPollDelayMs,
  readPollAfterSeconds,
} from "../JobLoop";
import KubectlExecutor from "../KubectlExecutor";
import { AgentPosture } from "../Posture";
import { AgentIdentity, AgentSession } from "../Registration";
import FakeKubectl, {
  FakeServiceAccount,
  makeTempDir,
} from "./Helpers/FakeKubectl";
import FakeOneUptime from "./Helpers/FakeOneUptime";

/*
 * A CLAIM THAT WAITS FOR WORK (#12448).
 *
 * The agent asked OneUptime for a job every 3 seconds: about 20 requests a
 * minute, nearly all answered "none". It now asks OneUptime to hold its
 * claim (waitSeconds) until a job is enqueued for it, so an idle agent
 * makes about 2 claims a minute and a job is picked up the moment it is
 * enqueued. A OneUptime from before #12448 ignores waitSeconds and answers
 * at once, and the agent then claims every poll interval, as it always did.
 *
 * Here: when the agent claims again (pure), the claim it sends, an idle
 * agent's claims minute by minute on a fake clock, what it does when
 * something on the way cuts its waiting claims, and, against a local
 * OneUptime that holds claims, a job's pick-up time and stop().
 */

const POSTURE: AgentPosture = {
  clusterIdentifier: "prod-us",
  inCluster: true,
  allowWrites: false,
  allowNodeOperations: false,
  writeNamespaces: [],
  aiSettings: { investigation: true, fixes: "Disabled", isConfigured: false },
};

// The agent's kubectl: never run here, as no job these tests hand out is one.
function kubectlExecutor(data: {
  kubectl: FakeKubectl;
  serviceAccount: FakeServiceAccount;
  tmpDir: string;
}): KubectlExecutor {
  return new KubectlExecutor({
    clusterName: "prod-us",
    allowWrites: false,
    allowWritesSetting: null,
    allowNodeOperations: false,
    allowNodeOperationsSetting: null,
    writeNamespaces: [],
    podNamespace: "oneuptime-agent",
    env: {
      PATH: data.kubectl.getPath(),
      KUBERNETES_SERVICE_HOST: "10.96.0.1",
      KUBERNETES_SERVICE_PORT: "443",
    },
    serviceAccount: data.serviceAccount.paths(),
    tmpDir: data.tmpDir,
  });
}

const POLL_INTERVAL_MS: number = 3_000;

function okEmpty(pollAfterSeconds?: number): IngestResponse {
  return {
    kind: "ok",
    status: 200,
    body:
      pollAfterSeconds === undefined
        ? { job: null }
        : { job: null, pollAfterSeconds },
    message: "OneUptime answered 200",
    retryAfterSeconds: null,
  };
}

// What a proxy or load balancer that cut the request answers.
function cut(): IngestResponse {
  return {
    kind: "transient",
    status: 504,
    body: null,
    message: "OneUptime at http://oneuptime answered 504 Gateway Time-out",
    retryAfterSeconds: null,
  };
}

function cancelled(): IngestResponse {
  return {
    kind: "transient",
    status: null,
    body: null,
    message: "Cancelled before OneUptime answered",
    retryAfterSeconds: null,
  };
}

describe("when the agent claims again", () => {
  test("readPollAfterSeconds: what an empty answer says about the next claim", () => {
    assert.strictEqual(
      readPollAfterSeconds({ job: null, pollAfterSeconds: 0 }),
      0,
    );
    assert.strictEqual(
      readPollAfterSeconds({ job: null, pollAfterSeconds: 12 }),
      12,
    );
    assert.strictEqual(
      readPollAfterSeconds({ job: null, pollAfterSeconds: 300 }),
      MAX_POLL_AFTER_SECONDS,
    );
    // A OneUptime from before #12448 says nothing: the poll interval applies.
    assert.strictEqual(readPollAfterSeconds({ job: null }), null);
    assert.strictEqual(readPollAfterSeconds(null), null);
    assert.strictEqual(readPollAfterSeconds({ pollAfterSeconds: -1 }), null);
    assert.strictEqual(readPollAfterSeconds({ pollAfterSeconds: "0" }), null);
    assert.strictEqual(
      readPollAfterSeconds({ pollAfterSeconds: Number.NaN }),
      null,
    );
  });

  test("a held claim answered empty: the next one at once", () => {
    assert.strictEqual(
      getNextPollDelayMs({
        pollIntervalMs: POLL_INTERVAL_MS,
        failuresInARow: 0,
        retryAfterSeconds: null,
        pollAfterSeconds: 0,
        claimElapsedMs: 25_000,
      }),
      0,
    );
  });

  test("an empty answer that came back at once: never more than one claim a poll interval", () => {
    assert.strictEqual(
      getNextPollDelayMs({
        pollIntervalMs: POLL_INTERVAL_MS,
        failuresInARow: 0,
        retryAfterSeconds: null,
        pollAfterSeconds: 0,
        claimElapsedMs: 100,
      }),
      2_900,
    );
  });

  test("pollAfterSeconds is followed, at most MAX_POLL_AFTER_SECONDS", () => {
    assert.strictEqual(
      getNextPollDelayMs({
        pollIntervalMs: POLL_INTERVAL_MS,
        failuresInARow: 0,
        retryAfterSeconds: null,
        pollAfterSeconds: 10,
        claimElapsedMs: 50,
      }),
      10_000,
    );
    assert.strictEqual(
      getNextPollDelayMs({
        pollIntervalMs: POLL_INTERVAL_MS,
        failuresInARow: 0,
        retryAfterSeconds: null,
        pollAfterSeconds: 300,
        claimElapsedMs: 50,
      }),
      MAX_POLL_AFTER_SECONDS * 1000,
    );
    // Under the 60 seconds OneUptime gives a command to be picked up.
    assert.ok(MAX_POLL_AFTER_SECONDS * 1000 < 60_000);
  });

  test("an answer without pollAfterSeconds (OneUptime before #12448): the poll interval, jittered, as before", () => {
    for (const random of [0, 0.5, 0.999]) {
      const delayMs: number = getNextPollDelayMs({
        pollIntervalMs: POLL_INTERVAL_MS,
        failuresInARow: 0,
        retryAfterSeconds: null,
        pollAfterSeconds: null,
        claimElapsedMs: 40,
        random: (): number => {
          return random;
        },
      });

      assert.ok(delayMs >= POLL_INTERVAL_MS * 0.85, `${delayMs}`);
      assert.ok(delayMs <= POLL_INTERVAL_MS * 1.15, `${delayMs}`);
    }
  });

  test("a failed claim backs off, whatever the answer before it said", () => {
    const delayMs: number = getNextPollDelayMs({
      pollIntervalMs: POLL_INTERVAL_MS,
      failuresInARow: 3,
      retryAfterSeconds: null,
      pollAfterSeconds: 0,
      claimElapsedMs: 25_000,
      random: (): number => {
        return 0.5;
      },
    });

    assert.ok(delayMs > POLL_INTERVAL_MS, `${delayMs}`);
  });
});

describe("how long a claim may wait (ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS)", () => {
  test("25 seconds by default, as long as OneUptime holds a claim", () => {
    assert.strictEqual(CLAIM_WAIT_ENV, "ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS");
    assert.strictEqual(DEFAULT_CLAIM_WAIT_SECONDS, 25);
    assert.strictEqual(MAX_CLAIM_WAIT_SECONDS, 25);
    assert.strictEqual(testConfig("http://oneuptime").claimWaitSeconds, 25);
  });

  test("whole seconds, at most 25; 0 turns the wait off", () => {
    assert.strictEqual(parseClaimWaitSeconds("10"), 10);
    assert.strictEqual(parseClaimWaitSeconds(" 7 "), 7);
    assert.strictEqual(parseClaimWaitSeconds("0"), 0);
    assert.strictEqual(parseClaimWaitSeconds("60"), 25);
    assert.strictEqual(
      testConfig("http://oneuptime", { [CLAIM_WAIT_ENV]: "0" })
        .claimWaitSeconds,
      0,
    );
  });

  test("anything else is the default", () => {
    for (const value of [undefined, "", "abc", "-1", "2.5", "10s"]) {
      assert.strictEqual(parseClaimWaitSeconds(value), 25, String(value));
    }
  });
});

describe("the claim the agent sends", () => {
  let server: FakeOneUptime;

  const credentials: AgentCredentials = {
    agentId: "agent-1",
    agentKey: "key-1",
  };

  before(async (): Promise<void> => {
    server = new FakeOneUptime();
    await server.start();
  });

  after(async (): Promise<void> => {
    await server.stop();
  });

  beforeEach((): void => {
    server.reset();
  });

  test("asks to wait with waitSeconds", async () => {
    const client: IngestClient = new IngestClient({
      oneuptimeUrl: server.url,
      apiKey: "k",
    });

    await client.claimNextJob(credentials, { waitSeconds: 25 });

    assert.deepStrictEqual(server.requestsTo("/claim-next-job")[0]!.body, {
      agentId: "agent-1",
      agentKey: "key-1",
      waitSeconds: 25,
    });
  });

  test("without a wait, exactly the claim it always sent", async () => {
    const client: IngestClient = new IngestClient({
      oneuptimeUrl: server.url,
      apiKey: "k",
    });

    await client.claimNextJob(credentials);
    await client.claimNextJob(credentials, { waitSeconds: 0 });

    for (const request of server.requestsTo("/claim-next-job")) {
      assert.deepStrictEqual(request.body, {
        agentId: "agent-1",
        agentKey: "key-1",
      });
    }
  });

  test("a waiting claim gets the usual timeout after its wait, not instead of it", async () => {
    const client: IngestClient = new IngestClient({
      oneuptimeUrl: server.url,
      apiKey: "k",
      timeoutMs: 300,
    });

    server.script("/claim-next-job", {
      json: { job: null, pollAfterSeconds: 0 },
      delayMs: 800,
    });
    const waited: IngestResponse = await client.claimNextJob(credentials, {
      waitSeconds: 1,
    });

    assert.strictEqual(waited.kind, "ok");

    server.script("/claim-next-job", { json: { job: null }, delayMs: 800 });
    const notWaiting: IngestResponse = await client.claimNextJob(credentials);

    assert.strictEqual(notWaiting.kind, "transient");
    assert.match(notWaiting.message, /No answer from OneUptime/);
  });
});

/*
 * An IngestClient whose claims a test answers: each claim is answered by
 * `answer` after its delay, on the clock the test runs (mock timers), and a
 * cancelled claim at once.
 */
interface ClaimCall {
  at: number;
  waitSeconds: number;
}

type ClaimAnswer = (call: ClaimCall) => {
  afterMs: number;
  response: IngestResponse;
};

class ScriptedClaims extends IngestClient {
  public readonly calls: Array<ClaimCall> = [];

  public constructor(private readonly answer: ClaimAnswer) {
    super({ oneuptimeUrl: "http://127.0.0.1:9", apiKey: "k" });
  }

  public override claimNextJob(
    _credentials: AgentCredentials,
    options: RequestOptions & { waitSeconds?: number | undefined } = {},
  ): Promise<IngestResponse> {
    const call: ClaimCall = {
      at: Date.now(),
      waitSeconds: options.waitSeconds ?? 0,
    };
    this.calls.push(call);

    const { afterMs, response } = this.answer(call);

    return new Promise<IngestResponse>(
      (resolve: (value: IngestResponse) => void): void => {
        const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
          resolve(response);
        }, afterMs);

        options.signal?.addEventListener(
          "abort",
          (): void => {
            clearTimeout(timer);
            resolve(cancelled());
          },
          { once: true },
        );
      },
    );
  }

  public claimsBetween(fromMs: number, toMs: number): Array<ClaimCall> {
    return this.calls.filter((call: ClaimCall): boolean => {
      return call.at >= fromMs && call.at < toMs;
    });
  }
}

// A OneUptime that holds a claim for as long as the agent asks, at most 25s.
const holdsClaims: ClaimAnswer = (call: ClaimCall) => {
  return {
    afterMs: Math.min(call.waitSeconds, 25) * 1000,
    response: call.waitSeconds > 0 ? okEmpty(0) : okEmpty(),
  };
};

// A OneUptime from before #12448: answers at once, and says nothing more.
const answersAtOnce: ClaimAnswer = () => {
  return { afterMs: 40, response: okEmpty() };
};

const START_MS: number = Date.parse("2026-12-03T10:00:00.000Z");

// Let the job loop's promises run between two ticks of the fake clock.
async function settle(): Promise<void> {
  for (let i: number = 0; i < 4; i++) {
    await new Promise<void>((resolve: () => void): void => {
      setImmediate(resolve);
    });
  }
}

async function advance(totalMs: number, stepMs: number = 100): Promise<void> {
  for (let passedMs: number = 0; passedMs < totalMs; passedMs += stepMs) {
    mock.timers.tick(Math.min(stepMs, totalMs - passedMs));
    await settle();
  }
}

describe("the job loop's claims, on a fake clock", () => {
  let server: FakeOneUptime;
  let kubectl: FakeKubectl;
  let serviceAccount: FakeServiceAccount;
  let tmpDir: string;
  let status: AgentStatus;
  let session: AgentSession;
  let logs: CapturedLogs;
  const loops: Array<JobLoop> = [];

  before(async (): Promise<void> => {
    server = new FakeOneUptime();
    await server.start();
    kubectl = new FakeKubectl();
    serviceAccount = new FakeServiceAccount({ namespace: "oneuptime-agent" });
    tmpDir = makeTempDir("agent-longpoll-");
  });

  after(async (): Promise<void> => {
    await server.stop();
    kubectl.cleanup();
    serviceAccount.cleanup();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  beforeEach(async (): Promise<void> => {
    server.reset();
    status = new AgentStatus();
    session = new AgentSession({
      client: new IngestClient({ oneuptimeUrl: server.url, apiKey: "k" }),
      config: testConfig(server.url),
      status,
      getPosture: (): Promise<AgentPosture> => {
        return Promise.resolve(POSTURE);
      },
      sleep: recordingSleep().sleep,
    });
    assert.ok(await session.ensureRegistered());
    logs = captureLogs();
    mock.timers.enable({ apis: ["setTimeout", "Date"], now: START_MS });
  });

  afterEach(async (): Promise<void> => {
    mock.timers.reset();
    logs.restore();
    for (const loop of loops.splice(0)) {
      await loop.stop(50);
    }
    await session.stop();
  });

  function loop(client: IngestClient, claimWaitSeconds: number): JobLoop {
    const created: JobLoop = new JobLoop({
      client,
      session,
      executor: kubectlExecutor({ kubectl, serviceAccount, tmpDir }),
      status,
      pollIntervalMs: POLL_INTERVAL_MS,
      claimWaitSeconds,
      sleep: recordingSleep().sleep,
    });
    loops.push(created);
    return created;
  }

  test("an idle agent makes at most 3 claims a minute against a OneUptime that holds them", async () => {
    const client: ScriptedClaims = new ScriptedClaims(holdsClaims);
    loop(client, 25).start();

    await advance(60_000);

    const claims: Array<ClaimCall> = client.claimsBetween(
      START_MS,
      START_MS + 60_000,
    );
    assert.ok(claims.length <= 3, `${claims.length} claims in a minute`);
    assert.ok(claims.length >= 2, `${claims.length} claims in a minute`);
    for (const claim of claims) {
      assert.strictEqual(claim.waitSeconds, 25);
    }

    // And it keeps that pace: about 24 claims in 10 minutes, not 200.
    await advance(9 * 60_000, 500);
    assert.ok(client.calls.length <= 25, `${client.calls.length} claims`);
  });

  test("against a OneUptime from before #12448, a claim every poll interval, as before", async () => {
    const client: ScriptedClaims = new ScriptedClaims(answersAtOnce);
    loop(client, 25).start();

    await advance(60_000);

    const claims: Array<ClaimCall> = client.claimsBetween(
      START_MS,
      START_MS + 60_000,
    );
    assert.ok(claims.length >= 15, `${claims.length} claims in a minute`);
    assert.ok(claims.length <= 24, `${claims.length} claims in a minute`);

    for (let i: number = 1; i < claims.length; i++) {
      const gapMs: number = claims[i]!.at - claims[i - 1]!.at;
      assert.ok(gapMs >= POLL_INTERVAL_MS * 0.85, `${gapMs}ms between claims`);
    }
  });

  test("an empty answer at once that says to ask now (a OneUptime shutting down) never makes the agent claim faster than its poll interval", async () => {
    const client: ScriptedClaims = new ScriptedClaims(() => {
      return { afterMs: 20, response: okEmpty(0) };
    });
    loop(client, 25).start();

    await advance(30_000);

    for (let i: number = 1; i < client.calls.length; i++) {
      const gapMs: number = client.calls[i]!.at - client.calls[i - 1]!.at;
      assert.ok(gapMs >= POLL_INTERVAL_MS, `${gapMs}ms between claims`);
    }
    assert.ok(client.calls.length <= 11, `${client.calls.length} claims`);
  });

  test("told to wait 300 seconds, the agent still claims again within 30", async () => {
    const client: ScriptedClaims = new ScriptedClaims(() => {
      return { afterMs: 20, response: okEmpty(300) };
    });
    loop(client, 25).start();

    await advance(1_000);
    assert.strictEqual(client.calls.length, 1);

    await advance(MAX_POLL_AFTER_SECONDS * 1000);
    assert.strictEqual(client.calls.length, 2);
    assert.ok(client.calls[1]!.at - client.calls[0]!.at <= 30_100);
  });

  test("with the wait turned off (0), no waitSeconds is sent and the agent claims every poll interval", async () => {
    const client: ScriptedClaims = new ScriptedClaims(holdsClaims);
    loop(client, 0).start();

    await advance(30_000);

    assert.ok(client.calls.length >= 8, `${client.calls.length} claims`);
    for (const call of client.calls) {
      assert.strictEqual(call.waitSeconds, 0);
    }
  });

  test("waiting claims cut on the way: the wait is halved, then turned off, and tried in full again an hour later", async () => {
    // A proxy that cuts any request still open after 8 seconds.
    const client: ScriptedClaims = new ScriptedClaims((call: ClaimCall) => {
      const holdMs: number = Math.min(call.waitSeconds, 25) * 1000;

      if (holdMs > 8_000) {
        return { afterMs: 8_000, response: cut() };
      }

      return holdsClaims(call);
    });
    loop(client, 25).start();

    // 25s cut at 8s, then 12s cut at 8s, then 6s: under the proxy's limit.
    await advance(5 * 60_000, 200);

    const asked: Array<number> = client.calls.map((call: ClaimCall): number => {
      return call.waitSeconds;
    });
    assert.deepStrictEqual(asked.slice(0, 3), [25, 12, 6]);
    assert.ok(
      asked.slice(2).every((wait: number): boolean => {
        return wait === 6;
      }),
      asked.join(","),
    );

    const warnings: Array<string> = logs
      .messages("warn")
      .filter((message: string): boolean => {
        return message.includes("ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS");
      });
    assert.strictEqual(warnings.length, 2);
    assert.match(warnings[0]!, /at most 12s/);
    assert.match(warnings[1]!, /at most 6s/);

    // An hour after the last cut, the full wait is tried again.
    await advance(CLAIM_WAIT_RETRY_FULL_AFTER_MS, 5_000);
    assert.ok(
      client.calls.some((call: ClaimCall): boolean => {
        return call.waitSeconds === 25 && call.at > START_MS + 60 * 60_000;
      }),
    );
  });

  test("cut below MIN_CLAIM_WAIT_SECONDS, the agent stops asking to wait", async () => {
    // A proxy that cuts any request after 5 seconds.
    const client: ScriptedClaims = new ScriptedClaims((call: ClaimCall) => {
      if (call.waitSeconds > 4) {
        return { afterMs: 5_000, response: cut() };
      }

      return holdsClaims(call);
    });
    loop(client, 8).start();

    await advance(60_000, 200);

    assert.strictEqual(client.calls[0]!.waitSeconds, 8);
    assert.ok(MIN_CLAIM_WAIT_SECONDS > 4);
    assert.strictEqual(client.calls[1]!.waitSeconds, 0);
    assert.ok(
      client.calls.slice(1).every((call: ClaimCall): boolean => {
        return call.waitSeconds === 0;
      }),
    );
  });

  test("a claim that fails at once (OneUptime unreachable) leaves the wait as it is", async () => {
    const client: ScriptedClaims = new ScriptedClaims((call: ClaimCall) => {
      if (client.calls.length <= 3) {
        return {
          afterMs: 30,
          response: {
            kind: "transient",
            status: null,
            body: null,
            message: "Could not reach OneUptime: connection refused",
            retryAfterSeconds: null,
          },
        };
      }

      return holdsClaims(call);
    });
    loop(client, 25).start();

    await advance(3 * 60_000, 200);

    assert.ok(client.calls.length > 4);
    assert.ok(
      client.calls.every((call: ClaimCall): boolean => {
        return call.waitSeconds === 25;
      }),
    );
  });
});

/*
 * A OneUptime that holds claims, over real HTTP: a claim with waitSeconds
 * is answered when a job is enqueued (enqueue) or after the wait, with
 * { job: null, pollAfterSeconds: 0 }. Set honoursWait to false for a
 * OneUptime from before #12448.
 */
interface HeldClaim {
  body: Record<string, unknown>;
  receivedAt: number;
  answeredAt: number | null;
  leftEarly: boolean;
}

class HoldingOneUptime {
  public url: string = "";
  public honoursWait: boolean = true;
  public readonly claims: Array<HeldClaim> = [];
  public readonly results: Array<{ jobId: string; receivedAt: number }> = [];
  private readonly pending: Array<Record<string, unknown>> = [];
  private readonly held: Array<{
    claim: HeldClaim;
    res: http.ServerResponse;
    timer: ReturnType<typeof setTimeout>;
  }> = [];
  private server: http.Server | null = null;

  public async start(): Promise<void> {
    this.server = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse): void => {
        const chunks: Array<Buffer> = [];
        req.on("data", (chunk: Buffer): void => {
          chunks.push(chunk);
        });
        req.on("end", (): void => {
          let body: Record<string, unknown> = {};
          try {
            body = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<
              string,
              unknown
            >;
          } catch {
            body = {};
          }
          this.handle(req.url || "/", body, res);
        });
      },
    );

    await new Promise<void>((resolve: () => void): void => {
      this.server!.listen(0, "127.0.0.1", resolve);
    });

    this.url = `http://127.0.0.1:${(this.server.address() as AddressInfo).port}`;
  }

  public async stop(): Promise<void> {
    for (const entry of this.held.splice(0)) {
      clearTimeout(entry.timer);
    }

    const server: http.Server | null = this.server;
    this.server = null;

    if (server) {
      server.closeAllConnections();
      await new Promise<void>((resolve: () => void): void => {
        server.close((): void => {
          resolve();
        });
      });
    }
  }

  public heldClaims(): number {
    return this.held.length;
  }

  public enqueue(job: Record<string, unknown>): void {
    const waiting:
      | {
          claim: HeldClaim;
          res: http.ServerResponse;
          timer: ReturnType<typeof setTimeout>;
        }
      | undefined = this.held.shift();

    if (!waiting) {
      this.pending.push(job);
      return;
    }

    clearTimeout(waiting.timer);
    this.answer(waiting.claim, waiting.res, { job });
  }

  private answer(
    claim: HeldClaim,
    res: http.ServerResponse,
    body: Record<string, unknown>,
  ): void {
    claim.answeredAt = Date.now();
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify(body));
  }

  private handle(
    url: string,
    body: Record<string, unknown>,
    res: http.ServerResponse,
  ): void {
    const path: string = url.split("?")[0] || "/";

    if (path.endsWith("/claim-next-job")) {
      const claim: HeldClaim = {
        body,
        receivedAt: Date.now(),
        answeredAt: null,
        leftEarly: false,
      };
      this.claims.push(claim);

      const job: Record<string, unknown> | undefined = this.pending.shift();

      if (job) {
        this.answer(claim, res, { job });
        return;
      }

      const waitSeconds: unknown = body["waitSeconds"];

      if (
        !this.honoursWait ||
        typeof waitSeconds !== "number" ||
        waitSeconds <= 0
      ) {
        this.answer(claim, res, { job: null });
        return;
      }

      const entry: {
        claim: HeldClaim;
        res: http.ServerResponse;
        timer: ReturnType<typeof setTimeout>;
      } = {
        claim,
        res,
        timer: setTimeout(
          (): void => {
            this.held.splice(this.held.indexOf(entry), 1);
            this.answer(claim, res, { job: null, pollAfterSeconds: 0 });
          },
          Math.min(waitSeconds, 25) * 1000,
        ),
      };
      this.held.push(entry);

      res.on("close", (): void => {
        if (!res.writableFinished) {
          claim.leftEarly = true;
          clearTimeout(entry.timer);
          const index: number = this.held.indexOf(entry);
          if (index >= 0) {
            this.held.splice(index, 1);
          }
        }
      });
      return;
    }

    const result: RegExpMatchArray | null = path.match(
      /\/job\/([^/]+)\/result$/,
    );

    if (result) {
      this.results.push({ jobId: result[1]!, receivedAt: Date.now() });
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ accepted: true }));
      return;
    }

    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ status: "ok" }));
  }
}

// A job this agent refuses at once (not a kubectl command): nothing runs.
function bashJob(jobId: string): Record<string, unknown> {
  return {
    jobId,
    origin: "AiInvestigation",
    stepId: "step-1",
    stepType: "Bash",
    timeoutInMs: 30_000,
    leaseExpiresAt: new Date(Date.now() + 30_000).toISOString(),
    payload: {},
  };
}

describe("against a OneUptime that holds claims", () => {
  let registrar: FakeOneUptime;
  let oneuptime: HoldingOneUptime;
  let kubectl: FakeKubectl;
  let serviceAccount: FakeServiceAccount;
  let tmpDir: string;
  let status: AgentStatus;
  let session: AgentSession;
  let identity: AgentIdentity;
  let logs: CapturedLogs;
  const loops: Array<JobLoop> = [];

  before(async (): Promise<void> => {
    registrar = new FakeOneUptime();
    await registrar.start();
    kubectl = new FakeKubectl();
    serviceAccount = new FakeServiceAccount({ namespace: "oneuptime-agent" });
    tmpDir = makeTempDir("agent-longpoll-");
  });

  after(async (): Promise<void> => {
    await registrar.stop();
    kubectl.cleanup();
    serviceAccount.cleanup();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  beforeEach(async (): Promise<void> => {
    oneuptime = new HoldingOneUptime();
    await oneuptime.start();
    status = new AgentStatus();
    session = new AgentSession({
      client: new IngestClient({ oneuptimeUrl: registrar.url, apiKey: "k" }),
      config: testConfig(registrar.url),
      status,
      getPosture: (): Promise<AgentPosture> => {
        return Promise.resolve(POSTURE);
      },
      sleep: recordingSleep().sleep,
    });
    identity = (await session.ensureRegistered())!;
    logs = captureLogs();
  });

  afterEach(async (): Promise<void> => {
    logs.restore();
    for (const loop of loops.splice(0)) {
      await loop.stop(1_000);
    }
    await session.stop();
    await oneuptime.stop();
  });

  function loop(claimWaitSeconds: number): JobLoop {
    const created: JobLoop = new JobLoop({
      client: new IngestClient({ oneuptimeUrl: oneuptime.url, apiKey: "k" }),
      session,
      executor: kubectlExecutor({ kubectl, serviceAccount, tmpDir }),
      status,
      // The default: what the agent waited between claims before #12448.
      pollIntervalMs: POLL_INTERVAL_MS,
      claimWaitSeconds,
      sleep: recordingSleep().sleep,
    });
    loops.push(created);
    return created;
  }

  test("a job enqueued while the agent waits is picked up within a second", async () => {
    loop(25).start();

    await eventually(() => {
      return oneuptime.heldClaims() === 1;
    });
    assert.strictEqual(oneuptime.claims[0]!.body["waitSeconds"], 25);
    assert.strictEqual(oneuptime.claims[0]!.body["agentId"], identity.agentId);

    // Mid-wait: before #12448, the next claim would come up to 3s later.
    await realSleep(700);
    const enqueuedAt: number = Date.now();
    oneuptime.enqueue(bashJob("job-1"));

    await eventually(() => {
      return oneuptime.results.length === 1;
    });

    // The claim waiting when the job was enqueued is the one that took it.
    assert.ok(
      oneuptime.claims[0]!.answeredAt! - enqueuedAt < 1_000,
      "answered within a second of the enqueue",
    );
    assert.strictEqual(oneuptime.results[0]!.jobId, "job-1");
    assert.ok(
      oneuptime.results[0]!.receivedAt - enqueuedAt < 1_000,
      `${oneuptime.results[0]!.receivedAt - enqueuedAt}ms from enqueue to result`,
    );

    // The agent goes straight back to waiting.
    await eventually(() => {
      return oneuptime.heldClaims() === 1 && oneuptime.claims.length === 2;
    });
  });

  test("stop() gives up a waiting claim at once, and OneUptime sees the agent go", async () => {
    const jobs: JobLoop = loop(25);
    jobs.start();

    await eventually(() => {
      return oneuptime.heldClaims() === 1;
    });

    const stoppingAt: number = Date.now();
    assert.strictEqual(await jobs.stop(5_000), true);
    assert.ok(Date.now() - stoppingAt < 1_000, "stopped without the wait");

    await eventually(() => {
      return oneuptime.claims[0]!.leftEarly;
    });
    assert.strictEqual(oneuptime.heldClaims(), 0);

    // Giving the claim up is not a failure.
    assert.strictEqual(
      logs.messages("warn").filter((message: string): boolean => {
        return message.includes("Could not ask OneUptime for work");
      }).length,
      0,
    );

    await realSleep(200);
    assert.strictEqual(oneuptime.claims.length, 1);
  });

  test("a OneUptime from before #12448 ignores the wait: the agent claims every poll interval, as before", async () => {
    oneuptime.honoursWait = false;
    loop(25).start();

    await realSleep(4_000);

    // At 0s and about 3s: no faster, whatever the agent asked.
    assert.ok(oneuptime.claims.length >= 2, `${oneuptime.claims.length}`);
    assert.ok(oneuptime.claims.length <= 3, `${oneuptime.claims.length}`);
    for (const claim of oneuptime.claims) {
      assert.strictEqual(claim.body["waitSeconds"], 25);
      assert.ok(claim.answeredAt! - claim.receivedAt < 500);
    }
  });
});
