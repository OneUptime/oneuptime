/*
 * ---------------------------------------------------------------------------
 * A probe that cannot register keeps trying until OneUptime answers
 * (#12959).
 *
 * It tried 10 times, 30 seconds apart, then exited: a probe started while
 * OneUptime was upgraded, or away for more than about five minutes, stayed
 * stopped. Now:
 *
 *   - no answer, a server error or a busy answer is tried again, 30 seconds
 *     after the first failure, doubling to every 5 minutes, for as long as
 *     it takes, each failure logged at error with why and when it tries
 *     again;
 *   - a refusal no retry changes (a wrong ID or key: 400, or 401, 403) stops
 *     the probe at once, with OneUptime's words, as a shipped key does.
 *
 * Each probe here is a fresh module registry loaded with the environment it
 * names; API.post and the sleeps are recorded, not performed.
 * ---------------------------------------------------------------------------
 */

import HTTPResponse from "Common/Types/API/HTTPResponse";
import APIException from "Common/Types/Exception/ApiException";
import { JSONObject } from "Common/Types/JSON";
import { ProbeConnectionRefusals } from "Common/Types/Probe/ProbeConnectionRefusals";

const postMock: jest.Mock = jest.fn();

jest.mock("Common/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return postMock(...args);
      },
    },
  };
});

const sleepsInMs: Array<number> = [];

jest.mock("Common/Types/Sleep", () => {
  return {
    __esModule: true,
    default: {
      sleep: async (ms: number): Promise<void> => {
        sleepsInMs.push(ms);
      },
    },
  };
});

const errorLog: Array<string> = [];
const warnLog: Array<string> = [];

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: (): void => {},
      info: (): void => {},
      warn: (value: unknown): void => {
        warnLog.push(value instanceof Error ? value.message : String(value));
      },
      error: (value: unknown): void => {
        errorLog.push(value instanceof Error ? value.message : String(value));
      },
    },
  };
});

type RegisterModule = typeof import("../../Services/Register");
type ReadinessModule = typeof import("../../Utils/ProbeReadiness");
type RetryModule = typeof import("../../Utils/RegistrationRetry");

interface Probe {
  Register: RegisterModule;
  ProbeReadiness: ReadinessModule;
  RegistrationRetry: RetryModule;
  /*
   * OneUptime's error answers as the probe's own modules know them: the
   * probe reads OneUptime's words only from an answer of this class.
   */
  HTTPErrorResponse: typeof import("Common/Types/API/HTTPErrorResponse").default;
}

const OPERATOR_PROBE_KEY: string = "2f5a8c1e4b7d0a3f6c9e2b5d8a1f4c7e0b3d6a9f";
const OPERATOR_REGISTER_PROBE_KEY: string =
  "8c1e4b7d0a3f6c9e2b5d8a1f4c7e0b3d6a9f2c5e";
const PROBE_ID: string = "11111111-2222-4333-8444-555555555555";

const ENVIRONMENT_NAMES: Array<string> = [
  "ONEUPTIME_URL",
  "PROBE_KEY",
  "PROBE_ID",
  "REGISTER_PROBE_KEY",
];

const savedEnvironment: Record<string, string | undefined> = {};

// A custom probe, or a global one registering itself, started afresh.
function loadProbe(kind: "custom" | "global"): Probe {
  for (const name of ENVIRONMENT_NAMES) {
    savedEnvironment[name] = process.env[name];
  }

  process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
  process.env["PROBE_KEY"] = OPERATOR_PROBE_KEY;

  if (kind === "custom") {
    process.env["PROBE_ID"] = PROBE_ID;
    delete process.env["REGISTER_PROBE_KEY"];
  } else {
    delete process.env["PROBE_ID"];
    process.env["REGISTER_PROBE_KEY"] = OPERATOR_REGISTER_PROBE_KEY;
  }

  let loaded: Probe | null = null;

  jest.isolateModules(() => {
    loaded = {
      // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
      Register: require("../../Services/Register"),
      // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
      ProbeReadiness: require("../../Utils/ProbeReadiness"),
      // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
      RegistrationRetry: require("../../Utils/RegistrationRetry"),
      // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
      HTTPErrorResponse: require("Common/Types/API/HTTPErrorResponse").default,
    };
  });

  return loaded!;
}

// The answers OneUptime gives, in order; the last one again after that.
function answerWith(answers: Array<unknown>): void {
  let index: number = 0;

  postMock.mockImplementation(async (): Promise<unknown> => {
    const answer: unknown = answers[Math.min(index, answers.length - 1)];
    index++;

    if (answer instanceof Error) {
      throw answer;
    }

    return answer;
  });
}

function noAnswer(): APIException {
  return new APIException("connect ECONNREFUSED 203.0.113.10:443");
}

function sum(values: Array<number>): number {
  return values.reduce((total: number, value: number): number => {
    return total + value;
  }, 0);
}

beforeEach(() => {
  postMock.mockReset();
  sleepsInMs.length = 0;
  errorLog.length = 0;
  warnLog.length = 0;
});

afterEach(() => {
  for (const name of ENVIRONMENT_NAMES) {
    if (savedEnvironment[name] === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = savedEnvironment[name];
    }
  }
});

describe("a probe started while OneUptime cannot be reached", () => {
  test("registers once OneUptime answers after 10 minutes, without stopping", async () => {
    // Seven attempts with no answer: 30 s, 1, 2, 4, 5, 5 and 5 minutes apart.
    answerWith([
      noAnswer(),
      noAnswer(),
      noAnswer(),
      noAnswer(),
      noAnswer(),
      noAnswer(),
      noAnswer(),
      new HTTPResponse<JSONObject>(200, {}, {}),
    ]);

    const probe: Probe = loadProbe("custom");

    expect(probe.ProbeReadiness.default.isRegistered()).toBe(false);

    await expect(
      probe.Register.default.registerProbe(),
    ).resolves.toBeUndefined();

    expect(postMock).toHaveBeenCalledTimes(8);
    expect(sleepsInMs).toEqual([
      30_000, 60_000, 120_000, 240_000, 300_000, 300_000, 300_000,
    ]);
    expect(sum(sleepsInMs)).toBeGreaterThan(10 * 60 * 1000);
    expect(probe.ProbeReadiness.default.isRegistered()).toBe(true);
  });

  test("logs initial startup retries at warn, then escalates persistent failures to error", async () => {
    answerWith([
      noAnswer(),
      noAnswer(),
      noAnswer(),
      new HTTPResponse<JSONObject>(200, {}, {}),
    ]);

    const probe: Probe = loadProbe("custom");

    await probe.Register.default.registerProbe();

    expect(warnLog).toEqual([
      "Failed to register probe with OneUptime at https://oneuptime.example.com/probe-ingest (attempt 1): connect ECONNREFUSED 203.0.113.10:443. Trying again in 30 seconds: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then.",
      "Failed to register probe with OneUptime at https://oneuptime.example.com/probe-ingest (attempt 2): connect ECONNREFUSED 203.0.113.10:443. Trying again in 1 minute: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then.",
    ]);
    expect(errorLog).toEqual([
      "Failed to register probe with OneUptime at https://oneuptime.example.com/probe-ingest (attempt 3): connect ECONNREFUSED 203.0.113.10:443. Trying again in 2 minutes: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then.",
    ]);
  });

  test("keeps trying past the 10 attempts it used to stop after", async () => {
    answerWith([
      ...Array.from({ length: 40 }, (): APIException => {
        return noAnswer();
      }),
      new HTTPResponse<JSONObject>(200, { _id: PROBE_ID }, {}),
    ]);

    const probe: Probe = loadProbe("global");

    await expect(
      probe.Register.default.registerProbe(),
    ).resolves.toBeUndefined();

    expect(postMock).toHaveBeenCalledTimes(41);
    expect(sleepsInMs).toHaveLength(40);
    expect(Math.max(...sleepsInMs)).toBe(5 * 60 * 1000);
    expect(probe.ProbeReadiness.default.isRegistered()).toBe(true);
  });

  test.each([500, 502, 503, 504, 404])(
    "tries again after an HTTP %i, such as a proxy's while OneUptime restarts",
    async (statusCode: number) => {
      const probe: Probe = loadProbe("custom");

      answerWith([
        new probe.HTTPErrorResponse(statusCode, {}, {}),
        new HTTPResponse<JSONObject>(200, {}, {}),
      ]);

      await expect(
        probe.Register.default.registerProbe(),
      ).resolves.toBeUndefined();

      expect(postMock).toHaveBeenCalledTimes(2);
      expect(sleepsInMs).toEqual([30_000]);
      expect(warnLog[0]).toContain(
        `(attempt 1): OneUptime answered HTTP ${statusCode}.`,
      );
      expect(errorLog).toEqual([]);
    },
  );

  test("waits out a busy answer's Retry-After", async () => {
    const probe: Probe = loadProbe("custom");

    answerWith([
      new probe.HTTPErrorResponse(
        429,
        { message: "Too many requests." },
        { "retry-after": "240" },
      ),
      new HTTPResponse<JSONObject>(200, {}, {}),
    ]);

    await probe.Register.default.registerProbe();

    expect(sleepsInMs).toEqual([240_000]);
  });
});

describe("a probe OneUptime refuses", () => {
  test("with a wrong ID or key: stops at once, saying OneUptime's words", async () => {
    const probe: Probe = loadProbe("custom");

    answerWith([
      new probe.HTTPErrorResponse(
        400,
        { message: ProbeConnectionRefusals.wrongIdOrKey },
        {},
      ),
    ]);

    const failure: unknown = await probe.Register.default.registerProbe().then(
      (): null => {
        return null;
      },
      (error: unknown): unknown => {
        return error;
      },
    );

    expect(failure).toBeInstanceOf(
      probe.RegistrationRetry.ProbeRegistrationRefusedError,
    );
    expect((failure as Error).message).toContain(
      `OneUptime answered (HTTP 400): ${ProbeConnectionRefusals.wrongIdOrKey}`,
    );
    expect(postMock).toHaveBeenCalledTimes(1);
    expect(sleepsInMs).toEqual([]);
    expect(errorLog).toEqual([(failure as Error).message]);
    expect(probe.ProbeReadiness.default.isRegistered()).toBe(false);
  });

  test.each([401, 403])(
    "with HTTP %i: stops at once",
    async (statusCode: number) => {
      const probe: Probe = loadProbe("global");

      answerWith([new probe.HTTPErrorResponse(statusCode, {}, {})]);

      await expect(probe.Register.default.registerProbe()).rejects.toThrow(
        `OneUptime answered HTTP ${statusCode} without saying why`,
      );

      expect(postMock).toHaveBeenCalledTimes(1);
      expect(sleepsInMs).toEqual([]);
    },
  );

  test("after an outage: keeps trying through it, then stops at the refusal", async () => {
    const probe: Probe = loadProbe("custom");

    answerWith([
      noAnswer(),
      new probe.HTTPErrorResponse(503, {}, {}),
      new probe.HTTPErrorResponse(
        400,
        { message: ProbeConnectionRefusals.wrongIdOrKey },
        {},
      ),
    ]);

    await expect(probe.Register.default.registerProbe()).rejects.toThrow(
      ProbeConnectionRefusals.wrongIdOrKey,
    );

    expect(postMock).toHaveBeenCalledTimes(3);
    expect(sleepsInMs).toEqual([30_000, 60_000]);
  });
});
