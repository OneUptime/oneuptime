import { JSONObject } from "Common/Types/JSON";
import Sleep from "Common/Types/Sleep";
import ProbeApiDiagnostics from "../../Utils/ProbeApiDiagnostics";
import sentBody from "./SentBody";

/*
 * OneUptime's ingest endpoints, as the probe's real request path meets them.
 *
 * A test that uses this drives the REAL API.fetch with the options a sender
 * built - its retries, its backoff, its budget - and replaces only what lies
 * under it. Axios's request function answers what the test scripted (the
 * test file mocks Common's copy of axios itself, since jest.mock is hoisted
 * per file), and the clock moves only when an attempt or a wait spends time.
 * So a test can say "OneUptime answered 503 twice, then stored it" or "the
 * attempt timed out", and read back exactly how many attempts the sender
 * made and how long it waited, with no network and no real minute.
 *
 * The same technique as Common's APIRetryPolicy tests, which cover API.fetch
 * itself; these cover the senders' choice of options.
 */

// What OneUptime does with one attempt.
export type SimulatedAnswer =
  // Stored what it was sent, and said so.
  | { kind: "stored" }
  // Answered with an error status, `tookMs` after the attempt started.
  | { kind: "error"; statusCode: number; message?: string; tookMs?: number }
  // Refused the connection: nothing reached OneUptime.
  | { kind: "refused" }
  // Never answered: the attempt ran out its own timeout.
  | { kind: "timeout" };

export interface SimulatedAttempt {
  url: string;
  startedAfterMs: number;
  timeoutInMs: number | undefined;
  data: unknown;
  /*
   * The JSON the attempt carried: its data, inflated when the sender
   * gzip-compressed it (ProbeUploadBody, from 8 KB).
   */
  body: unknown;
}

// What API.fetch hands axios for one attempt, as far as this reads it.
interface AttemptConfig {
  url?: string | undefined;
  timeout?: number | undefined;
  data?: unknown;
}

// Even a fast answer takes a moment.
const FAST_ANSWER_MS: number = 10;

const START_MS: number = 1_700_000_000_000;

export default class SimulatedIngest {
  public readonly attempts: Array<SimulatedAttempt> = [];
  public readonly waitsInMs: Array<number> = [];

  private nowMs: number = START_MS;
  private script: Array<SimulatedAnswer> = [{ kind: "stored" }];

  /*
   * Puts the simulation in place of the network, the clock and the waits.
   * `transport` is the mocked axios request function of the test file;
   * jest.restoreAllMocks() takes the rest back out.
   */
  public static install(transport: jest.Mock): SimulatedIngest {
    const simulation: SimulatedIngest = new SimulatedIngest();

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return simulation.nowMs;
    });

    jest
      .spyOn(Sleep, "sleep")
      .mockImplementation(async (ms: number): Promise<void> => {
        simulation.waitsInMs.push(ms);
        simulation.nowMs += ms;
      });

    // The middle of API's jitter, so every wait is exact: 1.5s, 3s, 6s, 12s.
    jest.spyOn(Math, "random").mockReturnValue(0.5);

    /*
     * After three transport failures in a row the probe's diagnostics
     * observer runs a real connectivity self-test against the configured
     * server. A test must not reach out to anything.
     */
    jest
      .spyOn(ProbeApiDiagnostics, "onRequestComplete")
      .mockImplementation((): void => {});

    transport.mockImplementation(
      async (config: AttemptConfig): Promise<JSONObject> => {
        return simulation.attempt(config);
      },
    );

    return simulation;
  }

  /*
   * How OneUptime answers each attempt in turn. Once the script runs out,
   * every later attempt gets its last answer again.
   */
  public answer(first: SimulatedAnswer, ...then: Array<SimulatedAnswer>): void {
    this.script = [first, ...then];
  }

  // Time spent since the simulation was installed.
  public get elapsedMs(): number {
    return this.nowMs - START_MS;
  }

  private async attempt(config: AttemptConfig): Promise<JSONObject> {
    const answer: SimulatedAnswer = this.script[
      Math.min(this.attempts.length, this.script.length - 1)
    ] as SimulatedAnswer;

    this.attempts.push({
      url: config.url || "",
      startedAfterMs: this.elapsedMs,
      timeoutInMs: config.timeout,
      data: config.data,
      body: sentBody(config.data),
    });

    if (answer.kind === "stored") {
      this.nowMs += FAST_ANSWER_MS;

      return {
        data: {},
        status: 200,
        statusText: "OK",
        headers: {},
      };
    }

    if (answer.kind === "error") {
      this.nowMs += answer.tookMs ?? FAST_ANSWER_MS;

      throw SimulatedIngest.axiosError({
        message: `Request failed with status code ${answer.statusCode}`,
        statusCode: answer.statusCode,
        body: answer.message ? { message: answer.message } : {},
      });
    }

    if (answer.kind === "refused") {
      this.nowMs += FAST_ANSWER_MS;

      throw SimulatedIngest.axiosError({
        message: "connect ECONNREFUSED 203.0.113.10:443",
        code: "ECONNREFUSED",
      });
    }

    this.nowMs += config.timeout || 0;

    throw SimulatedIngest.axiosError({
      message: `timeout of ${config.timeout}ms exceeded`,
      code: "ECONNABORTED",
    });
  }

  // An error shaped the way axios rejects, which is what API.fetch reads.
  private static axiosError(data: {
    message: string;
    code?: string;
    statusCode?: number;
    body?: JSONObject;
  }): Error {
    const error: Error & Record<string, unknown> = new Error(
      data.message,
    ) as Error & Record<string, unknown>;

    error.name = "AxiosError";
    error["isAxiosError"] = true;
    error["config"] = { headers: {} };
    error["toJSON"] = (): JSONObject => {
      return {};
    };

    if (data.code) {
      error["code"] = data.code;
    }

    if (data.statusCode !== undefined) {
      error["response"] = {
        status: data.statusCode,
        statusText: "",
        data: data.body || {},
        headers: {},
        config: { headers: {} },
      };
    }

    return error;
  }
}
