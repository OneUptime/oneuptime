import BrowserRun, {
  BrowserRunRequest,
  BrowserRunResponse,
  WorkerRunner,
  browserProxyFor,
  findBrowserExecutable,
  parseBrowserRunRequest,
  toReportedResult,
} from "../src/BrowserRun";
import {
  BrowserRunnerSettings,
  readBrowserRunnerSettings,
} from "../src/BrowserRunnerSettings";
import SyntheticRuntimeFault from "../src/SyntheticRuntime/SyntheticRuntimeFault";
import { SYNTHETIC_RUNTIME_CONTROLLER_HOST } from "../src/SyntheticRuntime/ControllerOrigin";
import {
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerResult,
} from "../src/SyntheticRuntime/SyntheticMonitorWorkerTypes";
import BrowserType from "../src/Types/BrowserType";
import ScreenSizeType from "../src/Types/ScreenSizeType";
import { TotpAlgorithm, TotpSecrets } from "../src/Utils/TotpParameters";
import fs from "fs";
import os from "os";
import path from "path";

const MAX_TIMEOUT: number = 600_000;

function request(
  overrides: Partial<BrowserRunRequest> = {},
): BrowserRunRequest {
  return {
    script: "return { data: 1 };",
    browserType: BrowserType.Chromium,
    screenSizeType: ScreenSizeType.Desktop,
    viewportWidth: 1920,
    viewportHeight: 1080,
    timeoutMs: 60_000,
    allowPrivateNetworks: false,
    ...overrides,
  };
}

function settings(
  overrides: Partial<BrowserRunnerSettings> = {},
): BrowserRunnerSettings {
  return { ...readBrowserRunnerSettings({}, null), ...overrides };
}

// A worker runner that answers each run with the next of `answers`, and keeps what it was asked.
class FakeWorkerRunner implements WorkerRunner {
  public readonly runs: Array<{
    payload: SyntheticMonitorWorkerConfig;
    timeoutInMs: number;
    queueTimeoutInMs?: number | undefined;
  }> = [];

  public constructor(
    private readonly answers: Array<SyntheticMonitorWorkerResult | Error>,
  ) {}

  public async run(options: {
    payload: SyntheticMonitorWorkerConfig;
    timeoutInMs: number;
    queueTimeoutInMs?: number | undefined;
  }): Promise<{ result: SyntheticMonitorWorkerResult }> {
    this.runs.push({
      payload: options.payload,
      timeoutInMs: options.timeoutInMs,
      queueTimeoutInMs: options.queueTimeoutInMs,
    });
    const answer: SyntheticMonitorWorkerResult | Error | undefined =
      this.answers.shift();

    if (!answer) {
      throw new Error("No more answers.");
    }

    if (answer instanceof Error) {
      throw answer;
    }

    return { result: answer };
  }
}

function ran(
  execution: Partial<
    NonNullable<SyntheticMonitorWorkerResult["screenSizes"][0]["execution"]>
  >,
  screenSizeType: ScreenSizeType = ScreenSizeType.Desktop,
): SyntheticMonitorWorkerResult {
  return {
    screenSizes: [
      {
        screenSizeType,
        elapsedInMs: 10,
        execution: {
          logMessages: [],
          capturedMetrics: [],
          screenshots: {},
          ...execution,
        },
      },
    ],
  };
}

// The browser or the runtime did not start: no fault of the script's.
function runtimeFault(message: string): SyntheticRuntimeFault {
  return new SyntheticRuntimeFault({ message });
}

describe("parseBrowserRunRequest", () => {
  test("takes what the Rust probe sends", () => {
    expect(
      parseBrowserRunRequest(
        {
          script: "return 1;",
          browserType: "Firefox",
          screenSizeType: "Mobile",
          viewportWidth: 360,
          viewportHeight: 640,
          timeoutMs: 1000,
          allowPrivateNetworks: true,
          privateNetworkHint: " Hint.",
          maxScreenshotBytes: 1024,
        },
        MAX_TIMEOUT,
      ),
    ).toEqual({
      script: "return 1;",
      browserType: BrowserType.Firefox,
      screenSizeType: ScreenSizeType.Mobile,
      viewportWidth: 360,
      viewportHeight: 640,
      timeoutMs: 1000,
      allowPrivateNetworks: true,
      privateNetworkHint: " Hint.",
      maxScreenshotBytes: 1024,
    });
    expect(
      parseBrowserRunRequest(
        { ...request(), privateNetworkHint: null },
        MAX_TIMEOUT,
      ),
    ).toEqual(request());
  });

  test("says what is wrong with anything else", () => {
    const cases: Array<[unknown, string]> = [
      [null, "The request must be a JSON object."],
      [[], "The request must be a JSON object."],
      [{ ...request(), script: 1 }, "script must be a string."],
      [
        { ...request(), browserType: "Webkit" },
        "browserType must be one of Chromium, Firefox.",
      ],
      [
        { ...request(), screenSizeType: "Watch" },
        "screenSizeType must be one of Mobile, Tablet, Desktop.",
      ],
      [
        { ...request(), viewportWidth: 0 },
        "viewportWidth must be a whole number from 1 to 10000.",
      ],
      [
        { ...request(), viewportHeight: 1.5 },
        "viewportHeight must be a whole number from 1 to 10000.",
      ],
      [
        { ...request(), timeoutMs: MAX_TIMEOUT + 1 },
        `timeoutMs must be a whole number from 1 to ${MAX_TIMEOUT}.`,
      ],
      [
        { ...request(), allowPrivateNetworks: "no" },
        "allowPrivateNetworks must be true or false.",
      ],
      [
        { ...request(), privateNetworkHint: 1 },
        "privateNetworkHint must be a string.",
      ],
      [
        { ...request(), maxScreenshotBytes: -1 },
        "maxScreenshotBytes must be a whole number from 0 to 25165824.",
      ],
      [
        { ...request(), maxScreenshotBytes: 24 * 1024 * 1024 + 1 },
        "maxScreenshotBytes must be a whole number from 0 to 25165824.",
      ],
      [
        { ...request(), totpSecrets: "invalid" },
        "totpSecrets must be a map of valid TOTP secret parameters.",
      ],
      [
        {
          ...request(),
          totpSecrets: {
            Login: {
              secret: "GEZDGNBVGY3TQOJQ",
              algorithm: "SHA1",
              digits: 6,
              period: 30,
            },
          },
        },
        "totpSecrets must be a map of valid TOTP secret parameters.",
      ],
    ];

    for (const [body, error] of cases) {
      expect(parseBrowserRunRequest(body, MAX_TIMEOUT)).toBe(error);
    }
  });
});

describe("toReportedResult", () => {
  test("reports the data the script returned, as JSON, as the Node probe did", () => {
    expect(toReportedResult({ data: { title: "OneUptime" } })).toEqual({
      title: "OneUptime",
    });
    expect(toReportedResult({ data: [1, NaN, undefined] })).toEqual([
      1,
      null,
      null,
    ]);
    expect(toReportedResult({ data: new Date(0) })).toBe(
      "1970-01-01T00:00:00.000Z",
    );

    // No data, or data JSON cannot hold: nothing.
    for (const value of [
      undefined,
      null,
      1,
      "data",
      [{ data: 1 }],
      { title: "no data" },
      { data: undefined },
      { data: (): void => {} },
      { data: BigInt(1) },
    ]) {
      expect(toReportedResult(value)).toBeUndefined();
    }

    const circular: Record<string, unknown> = {};
    circular["self"] = circular;
    expect(toReportedResult({ data: circular })).toBeUndefined();
  });
});

describe("browserProxyFor", () => {
  test("gives the browser the Node probe's proxy, bypassed for NO_PROXY and the runtime", () => {
    expect(
      browserProxyFor({ httpProxyUrl: null, httpsProxyUrl: null, noProxy: [] }),
    ).toBeUndefined();
    expect(
      browserProxyFor({
        httpProxyUrl: "http://proxy.internal:3128",
        httpsProxyUrl: null,
        noProxy: ["internal.example"],
      }),
    ).toEqual({
      server: "http://proxy.internal:3128",
      bypass: `${SYNTHETIC_RUNTIME_CONTROLLER_HOST},internal.example`,
    });
    // HTTPS_PROXY_URL first, its user name and password apart.
    expect(
      browserProxyFor({
        httpProxyUrl: "http://proxy.internal:3128",
        httpsProxyUrl: "http://us%40er:p%3Ass@secure.internal:3128",
        noProxy: [],
      }),
    ).toEqual({
      server: "http://us%40er:p%3Ass@secure.internal:3128",
      bypass: SYNTHETIC_RUNTIME_CONTROLLER_HOST,
      username: "us@er",
      password: "p:ss",
    });
    // A URL that does not parse is passed on as it is.
    expect(
      browserProxyFor({
        httpProxyUrl: "not a url",
        httpsProxyUrl: null,
        noProxy: [],
      }),
    ).toEqual({
      server: "not a url",
      bypass: SYNTHETIC_RUNTIME_CONTROLLER_HOST,
    });
  });
});

describe("findBrowserExecutable", () => {
  let browsersPath: string;

  beforeEach(() => {
    browsersPath = fs.mkdtempSync(path.join(os.tmpdir(), "browsers-"));
  });

  afterEach(() => {
    fs.rmSync(browsersPath, { recursive: true, force: true });
  });

  function install(file: string): string {
    const full: string = path.join(browsersPath, file);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, "");
    return full;
  }

  test("finds each browser where Playwright installed it", () => {
    install(
      "chromium_headless_shell-1243/chrome-headless-shell-linux64/chrome-headless-shell",
    );
    const chrome: string = install("chromium-1243/chrome-linux64/chrome");
    const firefox: string = install("firefox-1543/firefox/firefox");

    expect(findBrowserExecutable(BrowserType.Chromium, browsersPath)).toBe(
      chrome,
    );
    expect(findBrowserExecutable(BrowserType.Firefox, browsersPath)).toBe(
      firefox,
    );
  });

  test("says which browser it did not find", () => {
    expect(() => {
      return findBrowserExecutable(BrowserType.Chromium, browsersPath);
    }).toThrow("Chrome executable path not found.");
    install("chromium-1243/INSTALLATION_COMPLETE");
    expect(() => {
      return findBrowserExecutable(BrowserType.Chromium, browsersPath);
    }).toThrow("Chrome executable path not found.");
    expect(() => {
      return findBrowserExecutable(
        BrowserType.Firefox,
        path.join(browsersPath, "missing"),
      );
    }).toThrow("Firefox executable path not found.");
  });
});

describe("BrowserRun", () => {
  test("runs the check in a worker as the Node probe ran it", async () => {
    const worker: FakeWorkerRunner = new FakeWorkerRunner([
      ran({
        returnValue: { data: { title: "OneUptime" } },
        logMessages: ["visited"],
        capturedMetrics: [{ name: "lcp", value: 320 } as never],
        screenshots: { home: "iVBORw0KGgo=" },
        totpWaitInMs: 0,
      }),
    ]);
    const run: BrowserRun = new BrowserRun({
      settings: settings({
        chromiumSandboxEnabled: true,
        allowPrivateNetworkMonitors: true,
        maxScreenshotBytesPerCheck: 4096,
        httpProxyUrl: "http://proxy.internal:3128",
      }),
      workerRunner: worker,
      executableFor: (browserType: BrowserType): string => {
        return `/browsers/${browserType}`;
      },
    });

    const response: BrowserRunResponse = await run.run(
      request({ allowPrivateNetworks: true, maxScreenshotBytes: 1024 }),
    );

    expect(response).toEqual({
      result: { title: "OneUptime" },
      logMessages: ["visited"],
      capturedMetrics: [{ name: "lcp", value: 320 }],
      screenshots: { home: "iVBORw0KGgo=" },
      executionTimeInMS: expect.any(Number),
    });
    expect(worker.runs).toHaveLength(1);
    expect(worker.runs[0]).toEqual({
      payload: {
        code: "return { data: 1 };",
        browserType: BrowserType.Chromium,
        screenSizes: [
          {
            screenSizeType: ScreenSizeType.Desktop,
            viewport: { width: 1920, height: 1080 },
          },
        ],
        executablePath: "/browsers/Chromium",
        timeoutInMs: 60_000,
        chromiumSandboxEnabled: true,
        proxy: {
          server: "http://proxy.internal:3128",
          bypass: SYNTHETIC_RUNTIME_CONTROLLER_HOST,
        },
        egressPolicy: {
          allowPrivateNetworkAddresses: true,
          privateNetworkHint:
            " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it.",
        },
        args: {},
        // The check's share the probe gave this run.
        maxScreenshotBytes: 1024,
      },
      // The script's time and the worker's to start, as the Node probe gave it.
      timeoutInMs: 180_000,
      queueTimeoutInMs: 120_000,
    });
  });

  test("reaches private networks when the probe asks, and says it is the runner that refuses", async () => {
    const policyOf: (
      env: NodeJS.ProcessEnv,
      allowPrivateNetworks: boolean,
    ) => Promise<SyntheticMonitorWorkerConfig["egressPolicy"]> = async (
      env: NodeJS.ProcessEnv,
      allowPrivateNetworks: boolean,
    ): Promise<SyntheticMonitorWorkerConfig["egressPolicy"]> => {
      const worker: FakeWorkerRunner = new FakeWorkerRunner([ran({})]);
      await new BrowserRun({
        settings: readBrowserRunnerSettings(env, null),
        workerRunner: worker,
        executableFor: (): string => {
          return "/browsers/chrome";
        },
      }).run(
        request({
          allowPrivateNetworks,
          privateNetworkHint: " Ask the probe.",
        }),
      );
      return worker.runs[0]!.payload.egressPolicy;
    };

    expect(await policyOf({}, true)).toMatchObject({
      allowPrivateNetworkAddresses: true,
    });
    expect(await policyOf({}, false)).toEqual({
      allowPrivateNetworkAddresses: false,
      privateNetworkHint: " Ask the probe.",
    });
    expect(
      await policyOf({ PROBE_ALLOW_PRIVATE_NETWORK_MONITORS: "false" }, true),
    ).toEqual({
      allowPrivateNetworkAddresses: false,
      privateNetworkHint: expect.stringContaining(
        "On the browser runner, set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true",
      ),
    });

    // In a Kubernetes cluster: its API server stays out of reach either way.
    for (const [host, address] of [
      ["10.96.0.1", "10.96.0.1"],
      [" [fd00::1] ", "fd00::1"],
      ["api.cluster.example", undefined],
    ] as Array<[string, string | undefined]>) {
      expect(
        (await policyOf({ KUBERNETES_SERVICE_HOST: host }, true))
          ?.kubernetesServiceHost,
      ).toBe(address);
    }
  });

  test("keeps the screenshots the probe gives the run, or its own limit when it names none", async () => {
    const worker: FakeWorkerRunner = new FakeWorkerRunner([ran({}), ran({})]);
    const run: BrowserRun = new BrowserRun({
      settings: settings({ maxScreenshotBytesPerCheck: 4096 }),
      workerRunner: worker,
      executableFor: (): string => {
        return "/browsers/chrome";
      },
    });

    await run.run(request());
    await run.run(request({ maxScreenshotBytes: 1_000_000 }));
    expect(
      worker.runs.map((r: { payload: SyntheticMonitorWorkerConfig }) => {
        return r.payload.maxScreenshotBytes;
      }),
    ).toEqual([4096, 1_000_000]);
  });

  test("reports the script's error, and leaves out a wait for a one-time code", async () => {
    const run: BrowserRun = new BrowserRun({
      settings: settings(),
      workerRunner: new FakeWorkerRunner([
        ran({
          scriptError: "page.goto: net::ERR_NAME_NOT_RESOLVED",
          logMessages: ["before"],
          totpWaitInMs: 1_000_000,
        }),
      ]),
      executableFor: (): string => {
        return "/browsers/chrome";
      },
    });

    expect(await run.run(request())).toEqual({
      result: undefined,
      scriptError: "page.goto: net::ERR_NAME_NOT_RESOLVED",
      logMessages: ["before"],
      capturedMetrics: [],
      screenshots: {},
      executionTimeInMS: 0,
    });
  });

  test("runs a check whose browser did not start once more, as the Node probe did", async () => {
    const sleeps: Array<number> = [];
    const worker: FakeWorkerRunner = new FakeWorkerRunner([
      runtimeFault("The browser did not start."),
      ran({ returnValue: { data: "second" } }),
    ]);
    const run: BrowserRun = new BrowserRun({
      settings: settings(),
      workerRunner: worker,
      executableFor: (): string => {
        return "/browsers/chrome";
      },
      sleep: async (ms: number): Promise<void> => {
        sleeps.push(ms);
      },
    });

    expect((await run.run(request())).result).toBe("second");
    expect(worker.runs).toHaveLength(2);
    expect(sleeps).toEqual([2000]);

    // Twice: the second's fault is the check's.
    const failing: BrowserRun = new BrowserRun({
      settings: settings(),
      workerRunner: new FakeWorkerRunner([
        runtimeFault("The browser did not start."),
        runtimeFault("The browser did not start again."),
      ]),
      executableFor: (): string => {
        return "/browsers/chrome";
      },
      sleep: async (): Promise<void> => {},
    });
    expect(await failing.run(request())).toEqual({
      scriptError: "The browser did not start again.",
      logMessages: [],
      capturedMetrics: [],
      screenshots: {},
      executionTimeInMS: expect.any(Number),
    });
  });

  test("does not run again a check that failed otherwise", async () => {
    const cases: Array<[Array<SyntheticMonitorWorkerResult | Error>, string]> =
      [
        [[new Error("Worker exited.")], "Worker exited."],
        [
          [ran({}, ScreenSizeType.Mobile)],
          "Synthetic worker answered for other screen sizes than the ones it was asked to run.",
        ],
        [
          [{ screenSizes: [] }],
          "Synthetic worker answered for other screen sizes than the ones it was asked to run.",
        ],
        [
          [ran({ screenshots: { big: "A".repeat(8192) } })],
          "Synthetic worker kept more screenshot bytes than its share of the check's screenshot budget.",
        ],
        [
          [
            {
              screenSizes: [
                {
                  screenSizeType: ScreenSizeType.Desktop,
                  elapsedInMs: 1,
                  failure: { message: "The context did not open." } as never,
                },
              ],
            },
          ],
          "The context did not open.",
        ],
      ];

    for (const [answers, scriptError] of cases) {
      const worker: FakeWorkerRunner = new FakeWorkerRunner(answers);
      const run: BrowserRun = new BrowserRun({
        settings: settings({ maxScreenshotBytesPerCheck: 1024 }),
        workerRunner: worker,
        executableFor: (): string => {
          return "/browsers/chrome";
        },
        sleep: async (): Promise<void> => {},
      });

      expect((await run.run(request())).scriptError).toBe(scriptError);
      expect(worker.runs).toHaveLength(1);
    }

    // A browser that is not installed is said as the Node probe said it.
    const uninstalled: BrowserRun = new BrowserRun({
      settings: settings(),
      workerRunner: new FakeWorkerRunner([]),
      executableFor: (): string => {
        throw new Error("Firefox executable path not found.");
      },
    });
    expect(
      (await uninstalled.run(request({ browserType: BrowserType.Firefox })))
        .scriptError,
    ).toBe("Firefox executable path not found.");
  });

  test("forwards totpSecrets into the worker and returns issuedTotpCodes", async () => {
    const totpSecrets: TotpSecrets = {
      LoginCode: {
        secret: "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        algorithm: TotpAlgorithm.SHA256,
        digits: 8,
        periodInSeconds: 600,
      },
    };
    const parsed: BrowserRunRequest | string = parseBrowserRunRequest(
      {
        ...request(),
        totpSecrets,
      },
      MAX_TIMEOUT,
    );
    expect(parsed).toEqual({ ...request(), totpSecrets });

    const worker: FakeWorkerRunner = new FakeWorkerRunner([
      ran({
        returnValue: { data: "********" },
        logMessages: ["typed ********"],
        issuedTotpCodes: ["12345678"],
      }),
    ]);
    const run: BrowserRun = new BrowserRun({
      settings: settings(),
      workerRunner: worker,
      executableFor: (): string => {
        return "/browsers/chrome";
      },
    });

    const response: BrowserRunResponse = await run.run(
      parsed as BrowserRunRequest,
    );

    expect(worker.runs).toHaveLength(1);
    expect(worker.runs[0]!.payload.totpSecrets).toEqual(totpSecrets);
    expect(response.issuedTotpCodes).toEqual(["12345678"]);
  });
});
