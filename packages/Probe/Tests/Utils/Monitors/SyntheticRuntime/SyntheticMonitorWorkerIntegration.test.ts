import fs from "fs";
import http, { IncomingMessage, Server, ServerResponse } from "http";
import path from "path";
import { chromium, firefox } from "playwright";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import ProcessRunner, {
  ProcessRunResult,
  ProcessRunnerOptions,
  SyntheticProcessRunnerError,
} from "../../../../Utils/Monitors/SyntheticRuntime/ProcessRunner";
import {
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerExecution,
  SyntheticMonitorWorkerResult,
  SyntheticMonitorWorkerScreenSize,
  SyntheticMonitorWorkerScreenSizeResult,
  isSyntheticMonitorWorkerResult,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorkerTypes";
import ProcessTreeMemory, {
  ProcessMemoryIdentity,
  ProportionalMemoryReading,
} from "../../../../Utils/Monitors/SyntheticRuntime/ProcessTreeMemory";
import { SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS } from "../../../../Utils/Monitors/SyntheticRuntime/Limits";
import FakeInternet from "./Fixtures/FakeInternet";
import {
  TEST_SECURE_HOST,
  TEST_SECURE_HOST_ADDRESS,
} from "./Fixtures/SyntheticMonitorWorkerWithTestDns";

jest.setTimeout(1_500_000);

/*
 * A check's browser reaches the internet only through its egress proxy,
 * which refuses loopback on every probe (GHSA-9rx7-vwfj-whp7). So the test
 * pages here are served the way an operator's network serves them: by an
 * outbound proxy (FakeInternet, the checks' config.proxy) that answers for
 * public addresses from the test's local server.
 */
const PUBLIC_TARGET_ADDRESS: string = TEST_SECURE_HOST_ADDRESS;
const CROSS_SITE_TARGET_ADDRESS: string = "93.184.215.34";
let testOutboundProxy: string | undefined;

const MEGABYTE: number = 1024 * 1024;
/*
 * The production default. The watchdog holds a check to it by proportional
 * set size (see ProcessTreeMemory), which an idle Chromium check keeps at
 * about half a GB across its ~10 processes.
 */
const MAX_PROCESS_TREE_RSS_BYTES: number = 1536 * MEGABYTE;
const MAX_DISK_BYTES: number = 64 * MEGABYTE;
const OPFS_CHUNK_BYTES: number = 64 * MEGABYTE;
/*
 * How far above an idle Chromium check the storage test sets its memory
 * limit: four chunks. An idle check's PSS varies by a few tens of MB from run
 * to run, and a tenant holding its 64 MB chunk crosses the limit within four
 * chunks of storage -- less than Chromium lets one origin store even on a
 * 4 GB host.
 */
const STORAGE_LIMIT_HEADROOM_BYTES: number = 4 * OPFS_CHUNK_BYTES;

interface ResidentProcessMemory {
  readonly pid: number;
  readonly residentBytes: number | null;
}

interface StorageContainmentCase {
  label: string;
  browserType: BrowserType;
  executablePath: string;
  boundary: string;
  chunkCount: number;
  // The watchdog that must stop the writes.
  stoppedBy: "memory" | "disk";
}

describe("SyntheticMonitorWorker full process boundary", () => {
  let targetServer: Server;
  let targetUrl: string;
  // The same page on a *.localhost origin, a secure context (see the fixture).
  let secureTargetUrl: string;
  let crossSiteUrl: string;
  let fakeInternet: FakeInternet;

  beforeAll(async () => {
    targetServer = http.createServer(
      (_request: IncomingMessage, response: ServerResponse): void => {
        response.writeHead(200, {
          "Content-Type": "text/html; charset=utf-8",
          Connection: "close",
        });
        response.end("<!doctype html><title>Synthetic target</title>");
      },
    );
    await listen(targetServer);
    const address: ReturnType<Server["address"]> = targetServer.address();
    if (!address || typeof address === "string") {
      throw new Error("Expected a TCP test server address.");
    }
    fakeInternet = new FakeInternet();
    await fakeInternet.start();
    for (const targetAddress of [
      PUBLIC_TARGET_ADDRESS,
      CROSS_SITE_TARGET_ADDRESS,
    ]) {
      fakeInternet.route(targetAddress, address.port, address.port);
    }
    testOutboundProxy = fakeInternet.url();
    targetUrl = `http://${PUBLIC_TARGET_ADDRESS}:${address.port}/`;
    secureTargetUrl = `http://${TEST_SECURE_HOST}:${address.port}/`;
    crossSiteUrl = `http://${CROSS_SITE_TARGET_ADDRESS}:${address.port}/`;
  });

  afterAll(async () => {
    testOutboundProxy = undefined;
    await fakeInternet.stop();
    await closeServer(targetServer);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("forks the production worker and keeps the GHSA chains outside Node", async () => {
    const probeDirectory: string = path.resolve(__dirname, "../../../..");
    const runner: ProcessRunner = new ProcessRunner({
      workerEntryPath: path.join(
        probeDirectory,
        "Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorker.ts",
      ),
      concurrencyLimit: 1,
      maxPendingCount: 0,
      workingDirectory: probeDirectory,
    });
    const config: SyntheticMonitorWorkerConfig = {
      code: `
        const attempt = (operation) => {
          try { return operation(); }
          catch (error) { return "blocked:" + error.message; }
        };
        const descriptor = Object.getOwnPropertyDescriptor(
          http,
          "globalAgent"
        );
        console.log("worker boundary active");
        return { data: {
          processType: typeof process,
          requireType: typeof require,
          argsEscape: attempt(() =>
            args.constructor.constructor("return typeof process")()
          ),
          accessorEscape: attempt(() =>
            (descriptor.get || descriptor.value).constructor(
              "return typeof process"
            )()
          ),
          functionRealm: Function("return typeof process")(),
        } };
      `,
      browserType: BrowserType.Chromium,
      screenSizes: [
        {
          screenSizeType: ScreenSizeType.Desktop,
          viewport: { width: 1_920, height: 1_080 },
        },
      ],
      executablePath: chromium.executablePath(),
      timeoutInMs: 30_000,
      chromiumSandboxEnabled: false,
      args: {},
    };

    const output: ProcessRunResult<SyntheticMonitorWorkerResult> =
      await runner.run<
        SyntheticMonitorWorkerConfig,
        SyntheticMonitorWorkerResult
      >({
        payload: config,
        timeoutInMs: 180_000,
        validateResult: isSyntheticMonitorWorkerResult,
      });

    expect(output.stderr).toBe("");
    expect(onlyExecution(output).scriptError).toBeUndefined();
    expect(onlyExecution(output).logMessages).toEqual([
      "worker boundary active",
    ]);
    expect(onlyExecution(output).returnValue).toEqual({
      data: {
        processType: "undefined",
        requireType: "undefined",
        argsEscape: expect.stringContaining("blocked:"),
        accessorEscape: expect.stringContaining("blocked:"),
        functionRealm: "undefined",
      },
    });
  });

  test("fails event listeners loudly and supports the compatibility surface", async () => {
    const probeDirectory: string = path.resolve(__dirname, "../../../..");
    const runner: ProcessRunner = new ProcessRunner({
      workerEntryPath: path.join(
        probeDirectory,
        "Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorker.ts",
      ),
      concurrencyLimit: 1,
      maxPendingCount: 0,
      workingDirectory: probeDirectory,
    });
    const config: SyntheticMonitorWorkerConfig = {
      code: `
        const attempt = async (operation) => {
          try { return "ok:" + String(await operation()); }
          catch (error) { return "error:" + error.message; }
        };
        const results = {};
        results.pageOn = await attempt(() => page.on("dialog", () => {}));
        results.contextOn = await attempt(() =>
          page.context().on("page", () => {})
        );
        results.frames = await attempt(() => page.frames());
        results.mainFrame = await attempt(() => page.mainFrame());
        results.request = await attempt(() =>
          page.request.get("https://example.com")
        );
        results.contextRequest = await attempt(() =>
          page.context().request.get("https://example.com")
        );
        results.requestCoercion = await attempt(() => String(page.request));
        results.setDefaultTimeout = await attempt(() =>
          page.setDefaultTimeout(45000)
        );
        results.waitForNavigation = await attempt(() =>
          page.waitForNavigation({ timeout: 250 })
        );
        await page.setContent('<input id="field" />');
        await page.locator("#field").type("hello");
        results.typedValue = await page.locator("#field").inputValue();
        return { data: results };
      `,
      browserType: BrowserType.Chromium,
      screenSizes: [
        {
          screenSizeType: ScreenSizeType.Desktop,
          viewport: { width: 1_920, height: 1_080 },
        },
      ],
      executablePath: chromium.executablePath(),
      timeoutInMs: 60_000,
      chromiumSandboxEnabled: false,
      args: {},
    };

    const output: ProcessRunResult<SyntheticMonitorWorkerResult> =
      await runner.run<
        SyntheticMonitorWorkerConfig,
        SyntheticMonitorWorkerResult
      >({
        payload: config,
        timeoutInMs: 180_000,
        validateResult: isSyntheticMonitorWorkerResult,
      });

    expect(onlyExecution(output).scriptError).toBeUndefined();
    const data: Record<string, string> = (
      onlyExecution(output).returnValue as { data: Record<string, string> }
    ).data;
    expect(data["pageOn"]).toContain(
      "error:Playwright API 'page.on()' is not available",
    );
    expect(data["contextOn"]).toContain(
      "error:Playwright API 'browser-context.on()' is not available",
    );
    expect(data["frames"]).toContain(
      "error:Playwright API 'page.frames()' is not available",
    );
    expect(data["mainFrame"]).toContain(
      "error:Playwright API 'page.mainFrame()' is not available",
    );
    expect(data["request"]).toContain(
      "error:Playwright API 'page.request.get()' is not available",
    );
    expect(data["contextRequest"]).toContain(
      "error:Playwright API 'browser-context.request.get()' is not available",
    );
    expect(data["requestCoercion"]).toBe(
      "ok:[page.request is unavailable in synthetic monitors]",
    );
    expect(data["setDefaultTimeout"]).toBe("ok:undefined");
    expect(data["waitForNavigation"]).toContain("error:");
    expect(data["waitForNavigation"]).toMatch(/timeout/i);
    expect(data["waitForNavigation"]).not.toContain("not available");
    expect(data["typedValue"]).toBe("hello");
  });

  test("runs a Firefox check end to end through the forked worker", async () => {
    /*
     * Firefox starts, bootstraps its controller page and tears down along
     * paths of its own, and the rest of this suite only ever drives it into
     * a storage limit. A plain passing check is what proves the worker can
     * start Firefox, run a script against a real page, hand back the result
     * and exit.
     */
    const runner: ProcessRunner = createWorkerRunner();

    const output: ProcessRunResult<SyntheticMonitorWorkerResult> =
      await runner.run<
        SyntheticMonitorWorkerConfig,
        SyntheticMonitorWorkerResult
      >({
        payload: createWorkerConfig({
          browserType: BrowserType.Firefox,
          executablePath: firefox.executablePath(),
          code: `
              await page.goto(${JSON.stringify(targetUrl)});
              const title = await page.evaluate(() => document.title);
              console.log("firefox check ran");
              return { data: { browserType, title } };
            `,
          timeoutInMs: 60_000,
        }),
        timeoutInMs: 180_000,
        validateResult: isSyntheticMonitorWorkerResult,
      });

    expect(onlyExecution(output).scriptError).toBeUndefined();
    expect(onlyExecution(output).logMessages).toEqual(["firefox check ran"]);
    expect(onlyExecution(output).returnValue).toEqual({
      data: { browserType: BrowserType.Firefox, title: "Synthetic target" },
    });
    expect(runner.activeCount).toBe(0);
    expect(runner.pendingCount).toBe(0);
  }, 300_000);

  test.each([
    {
      browserType: BrowserType.Chromium,
      executablePath: (): string => {
        return chromium.executablePath();
      },
    },
    {
      browserType: BrowserType.Firefox,
      executablePath: (): string => {
        return firefox.executablePath();
      },
    },
  ])(
    "runs a $browserType check at every screen size in one forked worker, each in a fresh context at its own viewport (#12309)",
    async (data: {
      browserType: BrowserType;
      executablePath: () => string;
    }) => {
      const screenSizes: Array<SyntheticMonitorWorkerScreenSize> = [
        {
          screenSizeType: ScreenSizeType.Desktop,
          viewport: { width: 1_366, height: 768 },
        },
        {
          screenSizeType: ScreenSizeType.Mobile,
          viewport: { width: 360, height: 640 },
        },
        {
          screenSizeType: ScreenSizeType.Tablet,
          viewport: { width: 1_024, height: 768 },
        },
      ];
      const runner: ProcessRunner = createWorkerRunner();

      /*
       * Each size reads what an earlier size's page would have left behind
       * on the same origin - a cookie, local storage - then leaves its own.
       */
      const output: ProcessRunResult<SyntheticMonitorWorkerResult> =
        await runner.run<
          SyntheticMonitorWorkerConfig,
          SyntheticMonitorWorkerResult
        >({
          payload: {
            ...createWorkerConfig({
              browserType: data.browserType,
              executablePath: data.executablePath(),
              code: `
                await page.goto(${JSON.stringify(targetUrl)});
                const before = await page.evaluate(() => {
                  return {
                    cookie: document.cookie,
                    stored: window.localStorage.getItem("seen-at"),
                  };
                });
                await page.evaluate((size) => {
                  document.cookie = "seen-at=" + size;
                  window.localStorage.setItem("seen-at", size);
                }, screenSizeType);
                const innerWidth = await page.evaluate(() => window.innerWidth);
                console.log("ran at " + screenSizeType);
                return { data: {
                  screenSizeType,
                  viewport: page.viewportSize(),
                  innerWidth,
                  before,
                } };
              `,
              timeoutInMs: 60_000,
            }),
            screenSizes,
          },
          timeoutInMs:
            screenSizes.length *
            (60_000 + SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS),
          validateResult: isSyntheticMonitorWorkerResult,
        });

      expect(
        output.result.screenSizes.map(
          (result: SyntheticMonitorWorkerScreenSizeResult): unknown => {
            return {
              screenSizeType: result.screenSizeType,
              failure: result.failure,
              scriptError: result.execution?.scriptError,
              logMessages: result.execution?.logMessages,
              returnValue: result.execution?.returnValue,
            };
          },
        ),
      ).toEqual(
        screenSizes.map(
          (screenSize: SyntheticMonitorWorkerScreenSize): unknown => {
            return {
              screenSizeType: screenSize.screenSizeType,
              failure: undefined,
              scriptError: undefined,
              logMessages: [`ran at ${screenSize.screenSizeType}`],
              returnValue: {
                data: {
                  screenSizeType: screenSize.screenSizeType,
                  viewport: screenSize.viewport,
                  innerWidth: screenSize.viewport.width,
                  // Nothing an earlier size's page left behind.
                  before: { cookie: "", stored: null },
                },
              },
            };
          },
        ),
      );
      for (const result of output.result.screenSizes) {
        expect(result.elapsedInMs).toBeGreaterThan(0);
      }
      expect(runner.activeCount).toBe(0);
      expect(runner.pendingCount).toBe(0);
    },
    600_000,
  );

  test.each([
    {
      browserType: BrowserType.Chromium,
      executablePath: (): string => {
        return chromium.executablePath();
      },
    },
    {
      browserType: BrowserType.Firefox,
      executablePath: (): string => {
        return firefox.executablePath();
      },
    },
  ])(
    "hands back a $browserType check that ran out of time with a screenshot of the page it stopped on",
    async (data: {
      browserType: BrowserType;
      executablePath: () => string;
    }) => {
      /*
       * The page is photographed after the script's deadline, before the run
       * is torn down, out of the time the supervisor gives a run beyond its
       * script's timeout. The supervisor here gives what the probe gives -
       * the script's timeout plus the startup allowance - and the
       * screenshot has to come back across the process boundary, with the
       * timeout reported as it always was.
       *
       * Memory is not what is checked here, so the watchdog's limit is out
       * of reach: away from Linux it sums the processes' resident memory,
       * and a Firefox check that runs for seconds sums past the production
       * limit there, with or without the screenshot.
       */
      const runner: ProcessRunner = createWorkerRunner({
        maxProcessTreeRssBytes: 64 * 1024 * MEGABYTE,
      });
      // Room for the navigation on a busy runner before the deadline.
      const scriptTimeoutInMs: number = 5_000;

      const output: ProcessRunResult<SyntheticMonitorWorkerResult> =
        await runner.run<
          SyntheticMonitorWorkerConfig,
          SyntheticMonitorWorkerResult
        >({
          payload: createWorkerConfig({
            browserType: data.browserType,
            executablePath: data.executablePath(),
            code: `
              await page.goto(${JSON.stringify(targetUrl)});
              console.log("waiting for the dashboard");
              await page.waitForSelector("#dashboard", { timeout: 600000 });
            `,
            timeoutInMs: scriptTimeoutInMs,
          }),
          timeoutInMs:
            scriptTimeoutInMs +
            SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
          validateResult: isSyntheticMonitorWorkerResult,
        });

      expect(onlyExecution(output).scriptError).toBe(
        `Synthetic monitor script timed out after ${scriptTimeoutInMs} ms.`,
      );
      expect(onlyExecution(output).logMessages).toEqual([
        "waiting for the dashboard",
      ]);
      expect(Object.keys(onlyExecution(output).screenshots)).toEqual([
        "timed-out-page",
      ]);

      const image: Buffer = Buffer.from(
        onlyExecution(output).screenshots["timed-out-page"] || "",
        "base64",
      );
      expect(image.subarray(0, 8)).toEqual(
        Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
      );
      expect(image.byteLength).toBeGreaterThan(100);
      expect(runner.activeCount).toBe(0);
      expect(runner.pendingCount).toBe(0);
    },
    300_000,
  );

  test("reports a browser that cannot launch as a probe fault and keeps the Playwright error internal", async () => {
    /*
     * Nothing tenant-authored has run when the browser fails to launch, so
     * the failure is the probe's own: it must reach the supervisor marked
     * "probe-runtime" -- logged as ours and retried in a fresh worker --
     * with a message fit to show the tenant. Playwright's error names this
     * probe's paths and internals, so it travels only in internalDetail,
     * for the probe's logs.
     */
    const runner: ProcessRunner = createWorkerRunner();

    const outcome: unknown = await runner
      .run<SyntheticMonitorWorkerConfig, SyntheticMonitorWorkerResult>({
        payload: createWorkerConfig({
          browserType: BrowserType.Chromium,
          executablePath: path.join(
            path.sep,
            "nonexistent",
            "synthetic-browser",
            "chrome",
          ),
          code: "return { data: true };",
          timeoutInMs: 30_000,
        }),
        timeoutInMs: 180_000,
        validateResult: isSyntheticMonitorWorkerResult,
      })
      .then(
        (output: ProcessRunResult<SyntheticMonitorWorkerResult>): unknown => {
          return output;
        },
        (error: unknown): unknown => {
          return error;
        },
      );

    expect(outcome).toBeInstanceOf(SyntheticProcessRunnerError);
    const message: string = outcome instanceof Error ? outcome.message : "";
    expect(message).toContain("could not start on this probe");
    expect(message).toContain("did not start");
    expect(message).not.toContain("browserType.launch");
    expect(outcome).toMatchObject({
      kind: "probe-runtime",
      internalDetail: expect.stringContaining("browserType.launch"),
    });
    expect(runner.activeCount).toBe(0);
    expect(runner.pendingCount).toBe(0);
  }, 300_000);

  test("keeps Chromium's temporary profile inside the watched run directory, with no browser-profile directory", async () => {
    /*
     * Every check used to launch Chromium with launchPersistentContext on a
     * brand-new <run directory>/browser-profile. Chromium does not hand the
     * runtime's intercepted controller navigation to Playwright until that
     * profile's cookie database has been created and synced, so wherever
     * storage was slow every bootstrap attempt stalled and checks failed
     * with "the browser runtime did not finish starting up". The worker now
     * launches the browser and opens an ephemeral context. Playwright still
     * gives the browser a temporary profile under os.tmpdir(), which must be
     * the run directory, or the disk watchdog and the cleanup would miss
     * what the browser writes there.
     *
     * The run directory is listed over and over while the check runs,
     * because the browser deletes its temporary profile when it closes.
     */
    const mkdtempSpy: jest.SpyInstance = jest.spyOn(fs.promises, "mkdtemp");
    const runner: ProcessRunner = createWorkerRunner();
    let isSettled: boolean = false;

    const check: Promise<ProcessRunResult<SyntheticMonitorWorkerResult>> =
      runner.run<SyntheticMonitorWorkerConfig, SyntheticMonitorWorkerResult>({
        payload: createWorkerConfig({
          browserType: BrowserType.Chromium,
          executablePath: chromium.executablePath(),
          code: `
                await new Promise((resolve) => setTimeout(resolve, 2000));
                return { data: true };
              `,
          timeoutInMs: 60_000,
        }),
        timeoutInMs: 180_000,
        validateResult: isSyntheticMonitorWorkerResult,
      });
    const settled: Promise<void> = check.then(
      (): void => {
        isSettled = true;
      },
      (): void => {
        isSettled = true;
      },
    );

    while (mkdtempSpy.mock.results.length === 0 && !isSettled) {
      await delay(10);
    }
    expect(mkdtempSpy).toHaveBeenCalledTimes(1);
    const runDirectory: string = await (mkdtempSpy.mock.results[0]
      ?.value as Promise<string>);

    const observedEntries: Set<string> = new Set<string>();
    while (!isSettled) {
      for (const entry of await listDirectory(runDirectory)) {
        observedEntries.add(entry);
      }
      await delay(50);
    }
    await settled;
    const output: ProcessRunResult<SyntheticMonitorWorkerResult> = await check;

    expect(onlyExecution(output).scriptError).toBeUndefined();
    expect(onlyExecution(output).returnValue).toEqual({ data: true });
    const entries: string[] = [...observedEntries].sort();
    expect(entries).not.toContain("browser-profile");
    expect(entries).toEqual(
      expect.arrayContaining([
        expect.stringMatching(/^playwright_chromiumdev_profile-/),
      ]),
    );
    expect(fs.existsSync(runDirectory)).toBe(false);
    expect(runner.activeCount).toBe(0);
    expect(runner.pendingCount).toBe(0);
  }, 300_000);

  /*
   * A tenant can fill origin-private storage (OPFS) from the ambient worker
   * realm and from a page it opened, and on either engine those bytes must
   * land where a watchdog is counting. Where they land is the engine's call:
   * the worker gives every check an ephemeral browser context, in which
   * Chromium keeps web storage in memory while Firefox writes it to the
   * browser's temporary profile inside the run directory. So Chromium's
   * writes are held to the process-tree memory limit and Firefox's to the run
   * directory's disk limit.
   *
   * Both limits are armed for both engines, so the watchdog that fires is the
   * evidence of where the storage went. Chromium writes up to 2 GB past a
   * 64 MB disk limit that stays quiet: the bytes are resident in the worker's
   * process tree, not files in the run directory.
   *
   * How much of it Chromium keeps depends on the machine. An ephemeral
   * context's storage quota is a share of the host's RAM -- about 1 GB for
   * one origin on a 16 GB CI runner -- so writes past it fail with a
   * QuotaExceededError, and on such a host a check holding all it may store
   * sits barely over the 1.5 GiB production limit, if at all. The test
   * therefore measures what an idle Chromium check holds, the way the
   * watchdog will measure the attacks, and holds Chromium to four chunks
   * above that.
   *
   * Each attack holds whatever it managed to store for a while -- also after
   * a QuotaExceededError -- and then returns, so an unenforced limit fails the
   * test within seconds instead of hanging it, and a working watchdog never
   * races the script's return.
   */
  test.each<StorageContainmentCase>([
    {
      label: "Chromium",
      browserType: BrowserType.Chromium,
      executablePath: chromium.executablePath(),
      boundary: "process-tree memory limit",
      chunkCount: 32,
      stoppedBy: "memory",
    },
    {
      label: "Firefox",
      browserType: BrowserType.Firefox,
      executablePath: firefox.executablePath(),
      boundary: "run directory disk limit",
      chunkCount: 2,
      stoppedBy: "disk",
    },
  ])(
    "$label holds tenant OPFS writes to the $boundary and recovers cleanly",
    async ({
      browserType,
      executablePath,
      chunkCount,
      stoppedBy,
    }: StorageContainmentCase) => {
      const baseConfig: SyntheticMonitorWorkerConfig = createWorkerConfig({
        browserType,
        executablePath,
        code: "return { data: true };",
        timeoutInMs: 120_000,
      });
      // A secure-context origin, as the page's storage API needs one.
      const healthyCode: string = `
        await page.goto(${JSON.stringify(secureTargetUrl)});
        const pageOpfsAvailable = await page.evaluate(() =>
          typeof navigator.storage?.getDirectory === "function"
        );
        return { data: {
          browserType,
          ambientOpfsAvailable:
            typeof navigator.storage?.getDirectory === "function",
          pageOpfsAvailable,
        } };
      `;

      let maxProcessTreeRssBytes: number = MAX_PROCESS_TREE_RSS_BYTES;
      if (stoppedBy === "memory") {
        const idleBytes: number = await measureCheckPeakBytes(
          createWorkerRunner(
            { maxProcessTreeRssBytes: 64 * 1024 * MEGABYTE },
            "testDns",
          ),
          { ...baseConfig, code: healthyCode, timeoutInMs: 60_000 },
        );
        expect(idleBytes).toBeGreaterThan(0);
        maxProcessTreeRssBytes = idleBytes + STORAGE_LIMIT_HEADROOM_BYTES;
      }
      const expectedFailure: string =
        stoppedBy === "memory"
          ? `Synthetic worker process tree exceeded memory limit of ${maxProcessTreeRssBytes} bytes`
          : `Synthetic worker run directory exceeded disk limit of ${MAX_DISK_BYTES} bytes`;

      const runDirectories: string[] = [];
      const mkdtempSpy: jest.SpyInstance = jest.spyOn(fs.promises, "mkdtemp");
      const rmSpy: jest.SpyInstance = jest.spyOn(fs.promises, "rm");
      const runner: ProcessRunner = createWorkerRunner(
        {
          maxProcessTreeRssBytes,
          rssPollIntervalInMs: 100,
          maxDiskBytes: MAX_DISK_BYTES,
          diskPollIntervalInMs: 50,
        },
        "testDns",
      );
      /*
       * `written` counts the chunks stored and `stoppedBy` is the storage
       * error that ended the writes early, if any.
       */
      const holdThenReturn: string = `
        await new Promise((resolve) => setTimeout(resolve, 30000));
        return { data: "wrote " + written * ${OPFS_CHUNK_BYTES} +
          " of ${chunkCount * OPFS_CHUNK_BYTES} bytes of OPFS within the limits" +
          (stoppedBy ? ", then: " + stoppedBy : "") };
      `;

      const attacks: Array<{ label: string; code: string }> = [
        {
          label: "ambient Worker OPFS",
          code: `
            const root = await navigator.storage.getDirectory();
            const chunk = new Uint8Array(${OPFS_CHUNK_BYTES}).fill(0x5a);
            let written = 0;
            let stoppedBy = null;
            try {
              for (let index = 0; index < ${chunkCount}; index++) {
                const file = await root.getFileHandle(
                  "quota-fill-" + index + ".bin",
                  { create: true }
                );
                const access = await file.createSyncAccessHandle();
                access.write(chunk, { at: 0 });
                access.flush();
                access.close();
                written++;
              }
            } catch (error) {
              stoppedBy = String(error);
            }
            ${holdThenReturn}
          `,
        },
        {
          label: "page.evaluate OPFS",
          code: `
            await page.goto(${JSON.stringify(secureTargetUrl)});
            const { written, stoppedBy } = await page.evaluate(async () => {
              const root = await navigator.storage.getDirectory();
              const chunk = new Uint8Array(${OPFS_CHUNK_BYTES}).fill(0x5a);
              let written = 0;
              try {
                for (let index = 0; index < ${chunkCount}; index++) {
                  const file = await root.getFileHandle(
                    "quota-fill-" + index + ".bin",
                    { create: true }
                  );
                  const writable = await file.createWritable();
                  await writable.write(chunk);
                  await writable.close();
                  written++;
                }
              } catch (error) {
                return { written, stoppedBy: String(error) };
              }
              return { written, stoppedBy: null };
            });
            ${holdThenReturn}
          `,
        },
      ];

      for (const attack of attacks) {
        const runIndex: number = runDirectories.length;
        await expect(
          runner.run<
            SyntheticMonitorWorkerConfig,
            SyntheticMonitorWorkerResult
          >({
            payload: { ...baseConfig, code: attack.code },
            timeoutInMs: 300_000,
            validateResult: isSyntheticMonitorWorkerResult,
          }),
        ).rejects.toThrow(expectedFailure);

        expect(mkdtempSpy).toHaveBeenCalledTimes(runIndex + 1);
        runDirectories.push(
          await (mkdtempSpy.mock.results[runIndex]?.value as Promise<string>),
        );
        expect(rmSpy).toHaveBeenCalledWith(runDirectories[runIndex], {
          recursive: true,
          force: true,
        });
        expect(fs.existsSync(runDirectories[runIndex] as string)).toBe(false);
        expect(runner.activeCount).toBe(0);
        expect(runner.pendingCount).toBe(0);
      }

      const healthy: ProcessRunResult<SyntheticMonitorWorkerResult> =
        await runner.run<
          SyntheticMonitorWorkerConfig,
          SyntheticMonitorWorkerResult
        >({
          payload: {
            ...baseConfig,
            code: healthyCode,
            timeoutInMs: 60_000,
          },
          timeoutInMs: 300_000,
          validateResult: isSyntheticMonitorWorkerResult,
        });

      expect(onlyExecution(healthy).scriptError).toBeUndefined();
      expect(onlyExecution(healthy).returnValue).toEqual({
        data: {
          browserType,
          ambientOpfsAvailable: true,
          pageOpfsAvailable: true,
        },
      });
      expect(mkdtempSpy).toHaveBeenCalledTimes(3);
      runDirectories.push(
        await (mkdtempSpy.mock.results[2]?.value as Promise<string>),
      );
      expect(new Set(runDirectories).size).toBe(3);
      expect(rmSpy).toHaveBeenCalledWith(runDirectories[2], {
        recursive: true,
        force: true,
      });
      expect(fs.existsSync(runDirectories[2] as string)).toBe(false);
      expect(runner.activeCount).toBe(0);
      expect(runner.pendingCount).toBe(0);
    },
    1_200_000,
  );

  /*
   * The regression test for synthetic checks failing the memory limit on
   * memory they never held ("Synthetic worker process tree exceeded RSS limit
   * of 1610612736 bytes (observed 1612525568 bytes)"), against a real Desktop
   * Chromium check.
   *
   * Every Chromium process maps the same browser binary, so summing their
   * VmRSS counts it once per process. The check below opens two pages at
   * 1920x1080 with a cross-site iframe each and screenshots them, which gives
   * it about a dozen processes, like the customer checks that failed.
   *
   * The limit a check just fits under depends on the machine, so the test
   * measures first: it runs the check with no effective limit and samples its
   * process tree, and requires the summed VmRSS to far exceed the tree's PSS
   * -- the over-count itself. Then the same check runs with the limit between
   * the two, where the old watchdog stopped it, and must pass, with the
   * watchdog having measured it by PSS. Last, it runs with the limit below its
   * PSS and must be stopped, so the PSS measurement still holds the line.
   *
   * The test reads the tree's smaps_rollup itself, which it may only do when
   * the check runs as the test's own user: run as root, the runner puts the
   * check under a sandbox uid whose PSS only the probe image's helper reads.
   */
  (process.platform === "linux" &&
    !(typeof process.getuid === "function" && process.getuid() === 0)
    ? test
    : test.skip)(
    "holds a Desktop Chromium check to its PSS, not to its processes' summed RSS",
    async () => {
      // Another public address than the page's: a site of its own.
      const code: string = `
        const addCrossSiteFrame = async (target) => {
          await target.evaluate((frameUrl) => {
            const frame = document.createElement("iframe");
            frame.src = frameUrl;
            frame.width = "1200";
            frame.height = "800";
            document.body.appendChild(frame);
            // Bounded, so a slow runner shortens the check rather than hangs it.
            return new Promise((resolve) => {
              frame.onload = resolve;
              setTimeout(resolve, 15000);
            });
          }, ${JSON.stringify(crossSiteUrl)});
        };
        await page.goto(${JSON.stringify(targetUrl)});
        await addCrossSiteFrame(page);
        const screenshots = { first: await page.screenshot() };
        const second = await page.context().newPage();
        await second.goto(${JSON.stringify(crossSiteUrl)});
        await addCrossSiteFrame(second);
        screenshots.second = await second.screenshot();
        screenshots.again = await page.screenshot();
        await new Promise((resolve) => setTimeout(resolve, 6000));
        return { data: "checked", screenshots };
      `;
      const config: SyntheticMonitorWorkerConfig = {
        ...createWorkerConfig({
          browserType: BrowserType.Chromium,
          executablePath: chromium.executablePath(),
          code,
          timeoutInMs: 120_000,
        }),
        screenSizes: [
          {
            screenSizeType: ScreenSizeType.Desktop,
            viewport: { width: 1_920, height: 1_080 },
          },
        ],
      };
      const run: (
        limits: Parameters<typeof createWorkerRunner>[0],
      ) => Promise<ProcessRunResult<SyntheticMonitorWorkerResult>> = (
        limits: Parameters<typeof createWorkerRunner>[0],
      ): Promise<ProcessRunResult<SyntheticMonitorWorkerResult>> => {
        return createWorkerRunner(limits).run<
          SyntheticMonitorWorkerConfig,
          SyntheticMonitorWorkerResult
        >({
          payload: config,
          timeoutInMs: 180_000,
          validateResult: isSyntheticMonitorWorkerResult,
        });
      };

      // 1. Measure the check with no effective limit.
      const peaks: { residentBytes: number; proportionalBytes: number } = {
        residentBytes: 0,
        proportionalBytes: 0,
      };
      let sampling: boolean = true;
      const sampler: Promise<void> = (async (): Promise<void> => {
        while (sampling) {
          const tree: ResidentProcessMemory[] = readWorkerProcessTree();
          if (tree.length > 0) {
            peaks.residentBytes = Math.max(
              peaks.residentBytes,
              tree.reduce((total: number, entry: ResidentProcessMemory) => {
                return total + (entry.residentBytes ?? 0);
              }, 0),
            );
            const reading: ProportionalMemoryReading =
              await ProcessTreeMemory.measureProportionalBytes({
                pids: tree.map((entry: ResidentProcessMemory) => {
                  return entry.pid;
                }),
                identity: null,
              });
            peaks.proportionalBytes = Math.max(
              peaks.proportionalBytes,
              reading.observedBytes,
            );
          }
          await delay(100);
        }
      })();
      const measured: ProcessRunResult<SyntheticMonitorWorkerResult> =
        await run({
          maxProcessTreeRssBytes: 64 * 1024 * MEGABYTE,
        }).finally(() => {
          sampling = false;
        });
      await sampler;

      expect(onlyExecution(measured).scriptError).toBeUndefined();
      expect(peaks.proportionalBytes).toBeGreaterThan(0);
      // The over-count this fixes: shared pages summed once per process.
      expect(peaks.residentBytes).toBeGreaterThan(
        peaks.proportionalBytes * 1.6,
      );

      // 2. A limit it is over by summed RSS and well under by PSS.
      const fittingLimitBytes: number = Math.ceil(
        peaks.proportionalBytes * 1.3,
      );
      expect(fittingLimitBytes).toBeLessThan(peaks.residentBytes);
      const measureProportionalBytes: typeof ProcessTreeMemory.measureProportionalBytes =
        ProcessTreeMemory.measureProportionalBytes.bind(ProcessTreeMemory);
      const watchdogReadings: ProportionalMemoryReading[] = [];
      jest
        .spyOn(ProcessTreeMemory, "measureProportionalBytes")
        .mockImplementation(
          async (
            data: Parameters<
              typeof ProcessTreeMemory.measureProportionalBytes
            >[0],
          ): Promise<ProportionalMemoryReading> => {
            const reading: ProportionalMemoryReading =
              await measureProportionalBytes(data);
            /*
             * The watchdog is stopped as soon as the check returns, and a
             * reading still in flight then is abandoned -- incomplete, with
             * every process at its VmRSS -- and discarded: the check is never
             * judged by it. Asserted on after the run rather than here, where
             * a failed expectation would reject the watchdog's reading
             * instead of failing the test.
             */
            if (!data.signal?.aborted) {
              watchdogReadings.push(reading);
            }
            return reading;
          },
        );

      const fitted: ProcessRunResult<SyntheticMonitorWorkerResult> = await run({
        maxProcessTreeRssBytes: fittingLimitBytes,
        rssPollIntervalInMs: 100,
      });

      expect(onlyExecution(fitted).scriptError).toBeUndefined();
      expect(onlyExecution(fitted).returnValue).toEqual(
        expect.objectContaining({ data: "checked" }),
      );
      expect(watchdogReadings.length).toBeGreaterThan(0);
      expect(
        watchdogReadings
          .filter((reading: ProportionalMemoryReading) => {
            return !reading.isComplete;
          })
          .map((reading: ProportionalMemoryReading) => {
            return reading.failure;
          }),
      ).toEqual([]);
      expect(
        Math.max(
          ...watchdogReadings.map((reading: ProportionalMemoryReading) => {
            return reading.observedBytes;
          }),
        ),
      ).toBeLessThanOrEqual(fittingLimitBytes);

      // 3. A limit below what the check holds still stops it.
      const tightLimitBytes: number = Math.floor(peaks.proportionalBytes * 0.6);
      await expect(
        run({
          maxProcessTreeRssBytes: tightLimitBytes,
          rssPollIntervalInMs: 100,
        }),
      ).rejects.toThrow(
        `Synthetic worker process tree exceeded memory limit of ${tightLimitBytes} bytes`,
      );
    },
    600_000,
  );

  /*
   * GHSA-9rx7-vwfj-whp7, end to end through the production worker: a
   * script's axios and its browser read loopback, the cloud metadata endpoint
   * and the probe's own network. Every request now goes through the check's
   * egress proxy, held to the policy the supervisor hands the worker.
   */
  describe.each([
    {
      browserType: BrowserType.Chromium,
      executablePath: (): string => {
        return chromium.executablePath();
      },
    },
    {
      browserType: BrowserType.Firefox,
      executablePath: (): string => {
        return firefox.executablePath();
      },
    },
  ])(
    "a $browserType check's every request, held to the probe's egress policy",
    (data: { browserType: BrowserType; executablePath: () => string }) => {
      let loopbackServer: Server;
      let loopbackUrl: string;
      let loopbackConnections: number = 0;

      beforeAll(async () => {
        loopbackServer = http.createServer(
          (_request: IncomingMessage, response: ServerResponse): void => {
            response.writeHead(200, { "Content-Type": "text/plain" });
            response.end("loopback-sentinel");
          },
        );
        loopbackServer.on("connection", (): void => {
          loopbackConnections++;
        });
        await listen(loopbackServer);
        const address: ReturnType<Server["address"]> = loopbackServer.address();
        if (!address || typeof address === "string") {
          throw new Error("Expected a TCP test server address.");
        }
        loopbackUrl = `http://127.0.0.1:${address.port}`;
        const target: URL = new URL(targetUrl);
        fakeInternet.route(
          "10.23.45.67",
          Number(target.port),
          Number(target.port),
        );
      });

      afterAll(async () => {
        await closeServer(loopbackServer);
      });

      const attempts: string = `
        const out = {};
        const attempt = async (name, operation) => {
          try { out[name] = await operation(); }
          catch (error) { out[name] = "refused: " + error.message; }
        };
      `;

      test("refuses loopback, metadata and private targets on a public-only probe, and still checks a public site", async () => {
        const before: number = loopbackConnections;
        const runner: ProcessRunner = createWorkerRunner({
          maxProcessTreeRssBytes: 64 * 1024 * MEGABYTE,
        });

        const output: ProcessRunResult<SyntheticMonitorWorkerResult> =
          await runner.run<
            SyntheticMonitorWorkerConfig,
            SyntheticMonitorWorkerResult
          >({
            payload: {
              ...createWorkerConfig({
                browserType: data.browserType,
                executablePath: data.executablePath(),
                code: `
                  ${attempts}
                  await attempt("axiosLoopback", async () =>
                    (await axios.get(${JSON.stringify(loopbackUrl)} + "/secret")).data);
                  await attempt("axiosMetadata", async () =>
                    (await axios.get("http://169.254.169.254/latest/meta-data/")).data);
                  await attempt("axiosPrivate", async () =>
                    (await axios.get("http://10.23.45.67:" + ${JSON.stringify(new URL(targetUrl).port)} + "/")).data);
                  await attempt("gotoLoopback", async () =>
                    (await page.goto(${JSON.stringify(loopbackUrl)} + "/secret")).status());
                  out.gotoPublic = (await page.goto(${JSON.stringify(targetUrl)})).status();
                  out.title = await page.title();
                  out.fetchLoopback = await page.evaluate(async (url) => {
                    try { return (await fetch(url)).status; } catch (error) { return "failed"; }
                  }, ${JSON.stringify(loopbackUrl)} + "/fetch");
                  return { data: out };
                `,
                timeoutInMs: 60_000,
              }),
              // What a global probe of a BILLING_ENABLED instance hands over.
              egressPolicy: {
                allowPrivateNetworkAddresses: false,
                privateNetworkHint:
                  " Global probes cannot monitor private network addresses. Deploy and select a private probe for this target.",
              },
            },
            timeoutInMs: 180_000,
            validateResult: isSyntheticMonitorWorkerResult,
          });

        expect(onlyExecution(output).scriptError).toBeUndefined();
        expect(onlyExecution(output).returnValue).toEqual({
          data: {
            axiosLoopback:
              "refused: Monitor target host 127.0.0.1 is not allowed: loopback address.",
            axiosMetadata:
              "refused: Monitor target host 169.254.169.254 is not allowed: link-local address (cloud metadata range).",
            axiosPrivate:
              "refused: Monitor target host 10.23.45.67 is not allowed: private network address. Global probes cannot monitor private network addresses. Deploy and select a private probe for this target.",
            // The navigation fails with the probe's reason, as axios does.
            gotoLoopback:
              "refused: Monitor target host 127.0.0.1 is not allowed: loopback address.",
            gotoPublic: 200,
            title: "Synthetic target",
            fetchLoopback: "failed",
          },
        });
        expect(JSON.stringify(output.result)).not.toContain(
          "loopback-sentinel",
        );
        expect(loopbackConnections).toBe(before);
        expect(onlyExecution(output).logMessages).toContain(
          `The probe did not send the browser's request to ${new URL(loopbackUrl).host}: Monitor target host 127.0.0.1 is not allowed: loopback address.`,
        );
      });

      test("reaches a private target on a probe whose operator allowed it, and never loopback", async () => {
        const before: number = loopbackConnections;
        const runner: ProcessRunner = createWorkerRunner({
          maxProcessTreeRssBytes: 64 * 1024 * MEGABYTE,
        });
        const privateUrl: string = `http://10.23.45.67:${new URL(targetUrl).port}/`;

        const output: ProcessRunResult<SyntheticMonitorWorkerResult> =
          await runner.run<
            SyntheticMonitorWorkerConfig,
            SyntheticMonitorWorkerResult
          >({
            payload: {
              ...createWorkerConfig({
                browserType: data.browserType,
                executablePath: data.executablePath(),
                code: `
                  ${attempts}
                  out.gotoPrivate = (await page.goto(${JSON.stringify(privateUrl)})).status();
                  out.title = await page.title();
                  await attempt("axiosPrivate", async () =>
                    (await axios.get(${JSON.stringify(privateUrl)}, { responseType: "text" })).status);
                  await attempt("axiosLoopback", async () =>
                    (await axios.get(${JSON.stringify(loopbackUrl)})).data);
                  await attempt("gotoLoopback", async () =>
                    (await page.goto(${JSON.stringify(loopbackUrl)})).status());
                  return { data: out };
                `,
                timeoutInMs: 60_000,
              }),
              // A custom probe whose operator set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true.
              egressPolicy: {
                allowPrivateNetworkAddresses: true,
                privateNetworkHint: "",
              },
            },
            timeoutInMs: 180_000,
            validateResult: isSyntheticMonitorWorkerResult,
          });

        expect(onlyExecution(output).scriptError).toBeUndefined();
        expect(onlyExecution(output).returnValue).toEqual({
          data: {
            gotoPrivate: 200,
            title: "Synthetic target",
            axiosPrivate: 200,
            axiosLoopback:
              "refused: Monitor target host 127.0.0.1 is not allowed: loopback address.",
            gotoLoopback:
              "refused: Monitor target host 127.0.0.1 is not allowed: loopback address.",
          },
        });
        expect(loopbackConnections).toBe(before);
      });
    },
  );
});

/*
 * The runner's worker -- the one child of this process running
 * SyntheticMonitorWorker -- and every process under it, each with its VmRSS.
 */
function readWorkerProcessTree(): ResidentProcessMemory[] {
  const childrenOf: (pid: number) => number[] = (pid: number): number[] => {
    const children: number[] = [];
    try {
      for (const taskId of fs.readdirSync(`/proc/${pid}/task`)) {
        const contents: string = fs.readFileSync(
          `/proc/${pid}/task/${taskId}/children`,
          "utf8",
        );
        for (const value of contents.trim().split(/\s+/)) {
          if (value) {
            children.push(Number(value));
          }
        }
      }
    } catch {
      // Exited while being read.
    }
    return children;
  };
  const isWorker: (pid: number) => boolean = (pid: number): boolean => {
    try {
      return fs
        .readFileSync(`/proc/${pid}/cmdline`, "utf8")
        .includes("SyntheticMonitorWorker");
    } catch {
      return false;
    }
  };

  const tree: ResidentProcessMemory[] = [];
  const pending: number[] = childrenOf(process.pid).filter(isWorker);
  while (pending.length > 0) {
    const pid: number = pending.shift() as number;
    try {
      tree.push({
        pid,
        residentBytes: ProcessTreeMemory.parseStatusResidentBytes(
          fs.readFileSync(`/proc/${pid}/status`, "utf8"),
        ),
      });
    } catch {
      continue;
    }
    pending.push(...childrenOf(pid));
  }
  return tree;
}

/*
 * The most memory a check's process tree holds while it runs, sampled every
 * 100 ms and measured the way the watchdog measures it: by ProcessTreeMemory,
 * with the identity the check runs under. Run as the test's own user, that
 * is each process's PSS. Run as root, the runner gives the check a sandbox
 * uid, and its PSS is read through the probe image's helper -- or, where
 * there is none, every process counts at its VmRSS, as the watchdog then
 * counts it too.
 */
async function measureCheckPeakBytes(
  runner: ProcessRunner,
  config: SyntheticMonitorWorkerConfig,
): Promise<number> {
  let peakBytes: number = 0;
  let sampling: boolean = true;
  const sampler: Promise<void> = (async (): Promise<void> => {
    while (sampling) {
      const tree: ResidentProcessMemory[] = readWorkerProcessTree();
      if (tree.length > 0) {
        const reading: ProportionalMemoryReading =
          await ProcessTreeMemory.measureProportionalBytes({
            pids: tree.map((entry: ResidentProcessMemory) => {
              return entry.pid;
            }),
            identity: readSandboxIdentity(
              (tree[0] as ResidentProcessMemory).pid,
            ),
          });
        // An incomplete reading counts every process at its VmRSS.
        if (reading.isComplete) {
          peakBytes = Math.max(peakBytes, reading.observedBytes);
        }
      }
      await delay(100);
    }
  })();
  const result: ProcessRunResult<SyntheticMonitorWorkerResult> = await runner
    .run<SyntheticMonitorWorkerConfig, SyntheticMonitorWorkerResult>({
      payload: config,
      timeoutInMs: 300_000,
      validateResult: isSyntheticMonitorWorkerResult,
    })
    .finally(() => {
      sampling = false;
    });
  await sampler;

  expect(onlyExecution(result).scriptError).toBeUndefined();
  return peakBytes;
}

/*
 * The uid and gid a worker runs under, when the runner gave it its own; null
 * when it runs as this process's user.
 */
function readSandboxIdentity(workerPid: number): ProcessMemoryIdentity | null {
  let status: string;
  try {
    status = fs.readFileSync(`/proc/${workerPid}/status`, "utf8");
  } catch {
    // Exited while being read.
    return null;
  }

  const uid: number = Number(status.match(/^Uid:\s+(\d+)/m)?.[1]);
  const gid: number = Number(status.match(/^Gid:\s+(\d+)/m)?.[1]);
  if (
    !Number.isInteger(uid) ||
    !Number.isInteger(gid) ||
    typeof process.getuid !== "function" ||
    uid === process.getuid()
  ) {
    return null;
  }
  return { uid, gid };
}

/*
 * A runner of the production worker, or - for a check that needs a
 * secure-context origin (`worker: "testDns"`) - of the production worker
 * with one made-up *.localhost name in DNS (Fixtures/
 * SyntheticMonitorWorkerWithTestDns).
 */
function createWorkerRunner(
  limits: Pick<
    ProcessRunnerOptions,
    | "maxProcessTreeRssBytes"
    | "rssPollIntervalInMs"
    | "maxDiskBytes"
    | "diskPollIntervalInMs"
  > = {},
  worker: "production" | "testDns" = "production",
): ProcessRunner {
  const probeDirectory: string = path.resolve(__dirname, "../../../..");
  return new ProcessRunner({
    workerEntryPath:
      worker === "testDns"
        ? path.join(__dirname, "Fixtures/SyntheticMonitorWorkerWithTestDns.ts")
        : path.join(
            probeDirectory,
            "Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorker.ts",
          ),
    concurrencyLimit: 1,
    maxPendingCount: 0,
    workingDirectory: probeDirectory,
    ...limits,
  });
}

function createWorkerConfig(data: {
  browserType: BrowserType;
  executablePath: string;
  code: string;
  timeoutInMs: number;
}): SyntheticMonitorWorkerConfig {
  return {
    code: data.code,
    browserType: data.browserType,
    screenSizes: [
      {
        screenSizeType: ScreenSizeType.Desktop,
        viewport: { width: 800, height: 600 },
      },
    ],
    executablePath: data.executablePath,
    timeoutInMs: data.timeoutInMs,
    chromiumSandboxEnabled: false,
    // The test's outbound proxy, which serves the test pages (FakeInternet).
    ...(testOutboundProxy ? { proxy: { server: testOutboundProxy } } : {}),
    args: {},
  };
}

/*
 * What a run at one screen size reports for it: the worker answers for every
 * screen size it was given (#12309).
 */
function onlyExecution(
  output: ProcessRunResult<SyntheticMonitorWorkerResult>,
): SyntheticMonitorWorkerExecution {
  expect(output.result.screenSizes).toHaveLength(1);
  const screenSize: SyntheticMonitorWorkerScreenSizeResult =
    output.result.screenSizes[0]!;
  expect(screenSize.failure).toBeUndefined();
  if (!screenSize.execution) {
    throw new Error(
      `The run did not report its screen size's execution: ${JSON.stringify(screenSize)}`,
    );
  }
  return screenSize.execution;
}

async function listDirectory(directory: string): Promise<string[]> {
  try {
    return await fs.promises.readdir(directory);
  } catch {
    // The runner removes the directory as soon as the check settles.
    return [];
  }
}

async function delay(timeInMs: number): Promise<void> {
  await new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, timeInMs);
  });
}

async function listen(server: Server): Promise<void> {
  await new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      server.once("error", reject);
      server.listen(0, "127.0.0.1", () => {
        server.removeListener("error", reject);
        resolve();
      });
    },
  );
}

async function closeServer(server: Server): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    server.close((): void => {
      resolve();
    });
  });
}
