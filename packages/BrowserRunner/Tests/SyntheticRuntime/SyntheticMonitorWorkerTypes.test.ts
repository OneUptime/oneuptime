import BrowserType from "../../src/Types/BrowserType";
import ScreenSizeType from "../../src/Types/ScreenSizeType";
import {
  MAX_RUN_SCREENSHOT_BYTES,
  MAX_SCREEN_SIZES_PER_WORKER,
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerExecution,
  SyntheticMonitorWorkerScreenSizeResult,
  getRunScreenshotBytes,
  getScreenshotBytes,
  isSyntheticMonitorWorkerConfig,
  isSyntheticMonitorWorkerExecution,
  isSyntheticMonitorWorkerResult,
} from "../../src/SyntheticRuntime/SyntheticMonitorWorkerTypes";
import {
  MAX_NODE_TIMER_DELAY_IN_MS,
  MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
} from "../../src/SyntheticRuntime/Limits";
import { SYNTHETIC_RUNTIME_FAULT_KIND } from "../../src/SyntheticRuntime/SyntheticRuntimeFault";
import {
  MAX_SCREENSHOT_BYTES,
  MAX_TOTAL_SCREENSHOT_BYTES,
} from "../../src/SyntheticRuntime/RpcProtocol";

function validConfig(): SyntheticMonitorWorkerConfig {
  return {
    code: "return { data: true };",
    browserType: BrowserType.Chromium,
    screenSizes: [
      {
        screenSizeType: ScreenSizeType.Desktop,
        viewport: { width: 1_920, height: 1_080 },
      },
    ],
    executablePath: "/usr/bin/chromium",
    timeoutInMs: 60_000,
    chromiumSandboxEnabled: true,
    args: { region: "eu-west" },
  };
}

function validResult(): SyntheticMonitorWorkerExecution {
  return {
    returnValue: { data: true },
    logMessages: ["started"],
    capturedMetrics: [
      {
        name: "latency",
        value: 12.5,
        attributes: { route: "checkout" },
      },
    ],
    screenshots: {
      page: Buffer.from("synthetic-image").toString("base64"),
    },
  };
}

// What the worker says about one screen size whose script ran.
function ranAt(
  screenSizeType: ScreenSizeType,
): SyntheticMonitorWorkerScreenSizeResult {
  return { screenSizeType, elapsedInMs: 1_250, execution: validResult() };
}

describe("SyntheticMonitorWorkerTypes", () => {
  test("accepts a bounded production worker configuration", () => {
    expect(isSyntheticMonitorWorkerConfig(validConfig())).toBe(true);
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        browserType: BrowserType.Firefox,
        proxy: {
          server: "http://proxy.internal:8080",
          username: "probe",
          password: "secret",
          bypass: "localhost",
        },
      }),
    ).toBe(true);
  });

  test("rejects unknown configuration fields and non-copyable arguments", () => {
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        unexpectedHostOption: true,
      }),
    ).toBe(false);

    const cyclicArgs: Record<string, unknown> = {};
    cyclicArgs["self"] = cyclicArgs;
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        args: cyclicArgs,
      }),
    ).toBe(false);
  });

  test("rejects unsafe executable, viewport, proxy, and deadline values", () => {
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        executablePath: "chromium",
      }),
    ).toBe(false);
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        screenSizes: [
          {
            screenSizeType: ScreenSizeType.Desktop,
            viewport: { width: 1_920, height: 1_080, deviceScaleFactor: 4 },
          },
        ],
      }),
    ).toBe(false);
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        timeoutInMs: MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS + 1,
      }),
    ).toBe(false);
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        proxy: { server: "socks5://127.0.0.1:1080" },
      }),
    ).toBe(false);
  });

  /*
   * The probe's egress policy, as the supervisor hands it to the worker
   * (GHSA-9rx7-vwfj-whp7). Anything that is not exactly that shape is
   * refused, so a malformed value can never be read as a looser policy.
   */
  test.each([
    {
      label: "private addresses allowed, no hint",
      egressPolicy: {
        allowPrivateNetworkAddresses: true,
        privateNetworkHint: "",
      },
    },
    {
      label: "private addresses refused, with the probe's hint",
      egressPolicy: {
        allowPrivateNetworkAddresses: false,
        privateNetworkHint:
          " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it.",
      },
    },
    {
      label: "the Kubernetes API server of the probe's cluster",
      egressPolicy: {
        allowPrivateNetworkAddresses: true,
        privateNetworkHint: "",
        kubernetesServiceHost: "10.96.0.1",
      },
    },
    { label: "left out", egressPolicy: undefined },
  ])(
    "accepts the egress policy: $label",
    ({ egressPolicy }: { label: string; egressPolicy: unknown }) => {
      expect(
        isSyntheticMonitorWorkerConfig({ ...validConfig(), egressPolicy }),
      ).toBe(true);
    },
  );

  test.each([
    {
      label: "a string flag",
      egressPolicy: {
        allowPrivateNetworkAddresses: "true",
        privateNetworkHint: "",
      },
    },
    { label: "a missing flag", egressPolicy: { privateNetworkHint: "" } },
    {
      label: "a missing hint",
      egressPolicy: { allowPrivateNetworkAddresses: false },
    },
    {
      label: "a hint that is not text",
      egressPolicy: {
        allowPrivateNetworkAddresses: false,
        privateNetworkHint: 1,
      },
    },
    {
      label: "an unknown field",
      egressPolicy: {
        allowPrivateNetworkAddresses: false,
        privateNetworkHint: "",
        allowLoopback: true,
      },
    },
    {
      label: "an overlong hint",
      egressPolicy: {
        allowPrivateNetworkAddresses: false,
        privateNetworkHint: "x".repeat(2_001),
      },
    },
    {
      label: "a Kubernetes API server that is not an address",
      egressPolicy: {
        allowPrivateNetworkAddresses: true,
        privateNetworkHint: "",
        kubernetesServiceHost: "kubernetes",
      },
    },
    { label: "not an object", egressPolicy: true },
    { label: "null", egressPolicy: null },
  ])(
    "refuses an egress policy with $label",
    ({ egressPolicy }: { label: string; egressPolicy: unknown }) => {
      expect(
        isSyntheticMonitorWorkerConfig({ ...validConfig(), egressPolicy }),
      ).toBe(false);
    },
  );

  test("accepts legacy long timeouts through the exact safe boundary", () => {
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        timeoutInMs: 600_001,
      }),
    ).toBe(true);
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        timeoutInMs: MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
      }),
    ).toBe(true);
  });

  test("accepts a bounded copied worker result", () => {
    expect(isSyntheticMonitorWorkerExecution(validResult())).toBe(true);
  });

  test("rejects oversized logs, errors, and non-transferable return values", () => {
    expect(
      isSyntheticMonitorWorkerExecution({
        ...validResult(),
        logMessages: ["x".repeat(1_000_001)],
      }),
    ).toBe(false);
    expect(
      isSyntheticMonitorWorkerExecution({
        ...validResult(),
        scriptError: "x".repeat(4_001),
      }),
    ).toBe(false);

    const cyclicReturnValue: Record<string, unknown> = {};
    cyclicReturnValue["self"] = cyclicReturnValue;
    expect(
      isSyntheticMonitorWorkerExecution({
        ...validResult(),
        returnValue: cyclicReturnValue,
      }),
    ).toBe(false);
  });

  test("rejects metric count, shape, and attribute quota violations", () => {
    expect(
      isSyntheticMonitorWorkerExecution({
        ...validResult(),
        capturedMetrics: Array.from(
          { length: 101 },
          (_value: unknown, index: number) => {
            return { name: `metric-${index}`, value: index };
          },
        ),
      }),
    ).toBe(false);
    expect(
      isSyntheticMonitorWorkerExecution({
        ...validResult(),
        capturedMetrics: [
          { name: "metric", value: 1, attributes: { route: false } },
        ],
      }),
    ).toBe(false);
  });

  /*
   * A screenshot as large as the probe keeps is read in one pass: the
   * pattern that checked base64 before threw on one over about 3.3 MB.
   */
  describe("a screenshot's base64", () => {
    const largest: string = Buffer.alloc(MAX_SCREENSHOT_BYTES, 7).toString(
      "base64",
    );

    test.each([
      {
        label: "two padding characters",
        bytes: MAX_SCREENSHOT_BYTES,
        padding: "==",
      },
      { label: "no padding", bytes: MAX_SCREENSHOT_BYTES - 1, padding: "" },
      {
        label: "one padding character",
        bytes: MAX_SCREENSHOT_BYTES - 2,
        padding: "=",
      },
    ])(
      "accepts a screenshot as large as the probe keeps, or a byte or two smaller, ending in $label",
      ({
        bytes,
        padding,
      }: {
        label: string;
        bytes: number;
        padding: string;
      }) => {
        const page: string = Buffer.alloc(bytes, 7).toString("base64");
        expect(page.slice(-3).replace(/[^=]/g, "")).toBe(padding);

        expect(
          isSyntheticMonitorWorkerExecution({
            ...validResult(),
            screenshots: { page },
          }),
        ).toBe(true);
      },
    );

    test.each([
      {
        label: "a character base64 has not",
        page: `${largest.slice(0, -4)}AA!=`,
      },
      { label: "a line break", page: `${largest.slice(0, -4)}\nAAA` },
      { label: "a padding character inside it", page: `=${largest.slice(1)}` },
      { label: "a character too few", page: largest.slice(0, -1) },
    ])(
      "refuses a screenshot that large with $label, without throwing",
      ({ page }: { label: string; page: string }) => {
        expect(
          isSyntheticMonitorWorkerExecution({
            ...validResult(),
            screenshots: { page },
          }),
        ).toBe(false);
      },
    );

    test("refuses one byte more than the largest", () => {
      expect(
        isSyntheticMonitorWorkerExecution({
          ...validResult(),
          screenshots: {
            page: Buffer.alloc(MAX_SCREENSHOT_BYTES + 1, 7).toString("base64"),
          },
        }),
      ).toBe(false);
    });

    test.each([
      { label: "missing its padding", page: "YQ" },
      { label: "one padding character short", page: "YQ=" },
      { label: "padding in the middle", page: "YQ==YQ==" },
      { label: "padding before the last characters", page: "Y=Q=" },
      { label: "three padding characters", page: "Y===" },
      { label: "unused bits set", page: "YR==" },
      { label: "base64url's characters", page: "-_-_" },
      { label: "a trailing space", page: "YWJj " },
      { label: "padding only", page: "====" },
    ])("refuses base64 $label", ({ page }: { label: string; page: string }) => {
      expect(
        isSyntheticMonitorWorkerExecution({
          ...validResult(),
          screenshots: { page },
        }),
      ).toBe(false);
    });

    test.each([
      { label: "no padding", page: "YWJj" },
      { label: "one padding character", page: "YWI=" },
      { label: "two padding characters", page: "YQ==" },
      { label: "both of base64's last characters", page: "+/+/" },
    ])(
      "accepts base64 with $label",
      ({ page }: { label: string; page: string }) => {
        expect(
          isSyntheticMonitorWorkerExecution({
            ...validResult(),
            screenshots: { page },
          }),
        ).toBe(true);
      },
    );
  });

  test("rejects malformed and excessively aliased screenshot payloads", () => {
    expect(
      isSyntheticMonitorWorkerExecution({
        ...validResult(),
        screenshots: { page: "not base64" },
      }),
    ).toBe(false);

    const screenshots: Record<string, string> = {};
    for (let index: number = 0; index < 21; index++) {
      screenshots[`alias-${index}`] = Buffer.from(String(index)).toString(
        "base64",
      );
    }
    expect(
      isSyntheticMonitorWorkerExecution({ ...validResult(), screenshots }),
    ).toBe(false);
  });

  test("rejects unknown result fields", () => {
    expect(
      isSyntheticMonitorWorkerExecution({
        ...validResult(),
        hostHandle: { applySync: true },
      }),
    ).toBe(false);
  });

  /*
   * One worker runs every screen size of a browser (#12309): its config
   * names each, and its result answers for each, in order.
   */
  describe("screen sizes", () => {
    test("accepts every screen size a monitor can choose, in one config", () => {
      expect(
        isSyntheticMonitorWorkerConfig({
          ...validConfig(),
          screenSizes: [
            {
              screenSizeType: ScreenSizeType.Desktop,
              viewport: { width: 1_920, height: 1_080 },
            },
            {
              screenSizeType: ScreenSizeType.Mobile,
              viewport: { width: 360, height: 640 },
            },
            {
              screenSizeType: ScreenSizeType.Tablet,
              viewport: { width: 1_024, height: 768 },
            },
          ],
        }),
      ).toBe(true);
      expect(MAX_SCREEN_SIZES_PER_WORKER).toBe(3);
    });

    test.each([
      { label: "no screen size", screenSizes: [] },
      {
        label: "more screen sizes than a worker runs",
        screenSizes: Array.from({ length: 4 }, () => {
          return {
            screenSizeType: ScreenSizeType.Desktop,
            viewport: { width: 1_920, height: 1_080 },
          };
        }),
      },
      {
        label: "an unknown screen size",
        screenSizes: [
          { screenSizeType: "Watch", viewport: { width: 200, height: 200 } },
        ],
      },
      {
        label: "a screen size with no viewport",
        screenSizes: [{ screenSizeType: ScreenSizeType.Mobile }],
      },
      {
        label: "a viewport larger than any screen",
        screenSizes: [
          {
            screenSizeType: ScreenSizeType.Desktop,
            viewport: { width: 10_001, height: 1_080 },
          },
        ],
      },
      {
        label: "an unknown field",
        screenSizes: [
          {
            screenSizeType: ScreenSizeType.Desktop,
            viewport: { width: 1_920, height: 1_080 },
            isMobile: true,
          },
        ],
      },
      { label: "not a list", screenSizes: ScreenSizeType.Desktop },
    ])(
      "refuses a config with $label",
      ({ screenSizes }: { label: string; screenSizes: unknown }) => {
        expect(
          isSyntheticMonitorWorkerConfig({ ...validConfig(), screenSizes }),
        ).toBe(false);
      },
    );

    test("refuses the single screen size a worker config used to carry", () => {
      const legacy: Record<string, unknown> = {
        ...validConfig(),
        screenSizeType: ScreenSizeType.Desktop,
        viewport: { width: 1_920, height: 1_080 },
      };
      delete legacy["screenSizes"];

      expect(isSyntheticMonitorWorkerConfig(legacy)).toBe(false);
    });

    test("accepts a result that ran at some screen sizes and failed at another", () => {
      expect(
        isSyntheticMonitorWorkerResult({
          screenSizes: [
            ranAt(ScreenSizeType.Desktop),
            {
              screenSizeType: ScreenSizeType.Mobile,
              elapsedInMs: 30_004,
              failure: {
                message:
                  "Synthetic monitor could not start on this probe: the Chromium browser did not start.",
                stack: "SyntheticRuntimeFault: ...",
                kind: SYNTHETIC_RUNTIME_FAULT_KIND,
                internalDetail:
                  "The browser did not open a context and a page within 30000 ms.",
              },
            },
            ranAt(ScreenSizeType.Tablet),
          ],
        }),
      ).toBe(true);
    });

    test.each([
      { label: "no screen size", value: { screenSizes: [] } },
      {
        label: "more screen sizes than a worker runs",
        value: {
          screenSizes: [
            ranAt(ScreenSizeType.Desktop),
            ranAt(ScreenSizeType.Mobile),
            ranAt(ScreenSizeType.Tablet),
            ranAt(ScreenSizeType.Desktop),
          ],
        },
      },
      {
        label: "a screen size that both ran and failed",
        value: {
          screenSizes: [
            {
              ...ranAt(ScreenSizeType.Desktop),
              failure: { message: "worker failed" },
            },
          ],
        },
      },
      {
        label: "a screen size that neither ran nor failed",
        value: {
          screenSizes: [
            { screenSizeType: ScreenSizeType.Desktop, elapsedInMs: 10 },
          ],
        },
      },
      {
        label: "a failure with a diagnosis but no fault",
        value: {
          screenSizes: [
            {
              screenSizeType: ScreenSizeType.Desktop,
              elapsedInMs: 10,
              failure: { message: "worker failed", internalDetail: "detail" },
            },
          ],
        },
      },
      {
        label: "a failure with no message",
        value: {
          screenSizes: [
            {
              screenSizeType: ScreenSizeType.Desktop,
              elapsedInMs: 10,
              failure: { message: "" },
            },
          ],
        },
      },
      {
        label: "a negative duration",
        value: {
          screenSizes: [{ ...ranAt(ScreenSizeType.Desktop), elapsedInMs: -1 }],
        },
      },
      {
        label: "a fractional duration",
        value: {
          screenSizes: [
            { ...ranAt(ScreenSizeType.Desktop), elapsedInMs: 12.5 },
          ],
        },
      },
      {
        label: "a duration no timer could have run for",
        value: {
          screenSizes: [
            {
              ...ranAt(ScreenSizeType.Desktop),
              elapsedInMs: MAX_NODE_TIMER_DELAY_IN_MS + 1,
            },
          ],
        },
      },
      {
        label: "an unknown screen size",
        value: {
          screenSizes: [
            { ...ranAt(ScreenSizeType.Desktop), screenSizeType: "Watch" },
          ],
        },
      },
      {
        label: "an execution the worker could not have made",
        value: {
          screenSizes: [
            {
              ...ranAt(ScreenSizeType.Desktop),
              execution: { ...validResult(), screenshots: { page: "?" } },
            },
          ],
        },
      },
      {
        label: "an unknown field on a screen size",
        value: {
          screenSizes: [{ ...ranAt(ScreenSizeType.Desktop), hostHandle: true }],
        },
      },
      {
        label: "an unknown field beside the screen sizes",
        value: {
          screenSizes: [ranAt(ScreenSizeType.Desktop)],
          browser: "handle",
        },
      },
      // What one run answered before #12309.
      { label: "a single run's result", value: validResult() },
    ])("refuses a result with $label", ({ value }: { value: unknown }) => {
      expect(isSyntheticMonitorWorkerResult(value)).toBe(false);
    });

    /*
     * A run's screenshots at all its screen sizes together: no more than one
     * run's were before (#12309), however they are spread.
     */
    describe("a run's screenshot bytes", () => {
      // The largest screenshot there is; one string, shared by every entry.
      const largest: string = Buffer.alloc(MAX_SCREENSHOT_BYTES, 7).toString(
        "base64",
      );

      function ranWithScreenshots(
        screenSizeType: ScreenSizeType,
        count: number,
        extra: Record<string, string> = {},
      ): SyntheticMonitorWorkerScreenSizeResult {
        const screenshots: Record<string, string> = { ...extra };
        for (let index: number = 0; index < count; index++) {
          screenshots[`${screenSizeType}-${index}`] = largest;
        }
        return {
          ...ranAt(ScreenSizeType.Desktop),
          screenSizeType,
          execution: { ...validResult(), screenshots },
        };
      }

      test("are held to what one run kept", () => {
        expect(MAX_RUN_SCREENSHOT_BYTES).toBe(MAX_TOTAL_SCREENSHOT_BYTES);
        expect(MAX_RUN_SCREENSHOT_BYTES).toBe(5 * MAX_SCREENSHOT_BYTES);
      });

      test("accepts a run whose screen sizes' screenshots add up to exactly that", () => {
        expect(
          isSyntheticMonitorWorkerResult({
            screenSizes: [
              ranWithScreenshots(ScreenSizeType.Desktop, 2),
              ranWithScreenshots(ScreenSizeType.Mobile, 2),
              ranWithScreenshots(ScreenSizeType.Tablet, 1),
            ],
          }),
        ).toBe(true);
      });

      test.each([
        // Each padding a base64 string can end with, counted to the byte.
        { label: "no padding", bytes: "abc" },
        { label: "one padding character", bytes: "ab" },
        { label: "two padding characters", bytes: "a" },
      ])(
        "refuses one byte more, ending in $label",
        ({ bytes }: { label: string; bytes: string }) => {
          const extra: string = Buffer.from(bytes).toString("base64");

          // Each screen size alone is well within what one execution may hold.
          expect(
            isSyntheticMonitorWorkerResult({
              screenSizes: [
                ranWithScreenshots(ScreenSizeType.Desktop, 2),
                ranWithScreenshots(ScreenSizeType.Mobile, 2),
                ranWithScreenshots(ScreenSizeType.Tablet, 1, {
                  [`one more: ${bytes.length}`]: extra,
                }),
              ],
            }),
          ).toBe(false);
          expect(
            isSyntheticMonitorWorkerResult({
              screenSizes: [
                ranWithScreenshots(ScreenSizeType.Desktop, 2),
                ranWithScreenshots(ScreenSizeType.Mobile, 2),
                {
                  ...ranAt(ScreenSizeType.Tablet),
                  execution: {
                    ...validResult(),
                    screenshots: {
                      fits: Buffer.alloc(
                        MAX_SCREENSHOT_BYTES - bytes.length,
                        7,
                      ).toString("base64"),
                      [`one more: ${bytes.length}`]: extra,
                    },
                  },
                },
              ],
            }),
          ).toBe(true);
        },
      );
    });
  });
});

/*
 * #12310: the supervisor gives each run its share of the check's screenshot
 * budget (maxScreenshotBytes), and holds the run's answer to it.
 */
describe("a run's screenshot allowance", () => {
  test.each([0, 1, 4 * 1024 * 1024, MAX_RUN_SCREENSHOT_BYTES])(
    "is a whole number of bytes, from none up to what one run kept: %d",
    (maxScreenshotBytes: number) => {
      expect(
        isSyntheticMonitorWorkerConfig({
          ...validConfig(),
          maxScreenshotBytes,
        }),
      ).toBe(true);
    },
  );

  test("may be left out: the run keeps at most what one run kept", () => {
    const config: SyntheticMonitorWorkerConfig = validConfig();
    expect(config.maxScreenshotBytes).toBeUndefined();
    expect(isSyntheticMonitorWorkerConfig(config)).toBe(true);
  });

  test.each([
    { label: "below zero", value: -1 },
    { label: "a fraction", value: 1.5 },
    { label: "more than one run kept", value: MAX_RUN_SCREENSHOT_BYTES + 1 },
    { label: "not a number", value: "8388608" },
    { label: "NaN", value: Number.NaN },
    { label: "infinite", value: Number.POSITIVE_INFINITY },
    { label: "null", value: null },
  ])("refuses one $label", ({ value }: { label: string; value: unknown }) => {
    expect(
      isSyntheticMonitorWorkerConfig({
        ...validConfig(),
        maxScreenshotBytes: value,
      }),
    ).toBe(false);
  });

  test.each([
    { label: "no padding", bytes: 3 },
    { label: "two padding characters", bytes: 4 },
    { label: "one padding character", bytes: 5 },
    { label: "nothing", bytes: 0 },
  ])(
    "counts a screenshot's bytes from its base64, ending in $label",
    ({ bytes }: { label: string; bytes: number }) => {
      expect(
        getScreenshotBytes({ page: Buffer.alloc(bytes, 7).toString("base64") }),
      ).toBe(bytes);
    },
  );

  test("counts a run's screenshots at every screen size, and none at one that failed", () => {
    expect(
      getRunScreenshotBytes([
        {
          ...ranAt(ScreenSizeType.Desktop),
          execution: {
            ...validResult(),
            screenshots: {
              a: Buffer.alloc(10).toString("base64"),
              b: Buffer.alloc(11).toString("base64"),
            },
          },
        },
        {
          screenSizeType: ScreenSizeType.Mobile,
          elapsedInMs: 0,
          failure: {
            message: "Target page, context or browser has been closed",
          },
        },
        {
          ...ranAt(ScreenSizeType.Tablet),
          execution: {
            ...validResult(),
            screenshots: { c: Buffer.alloc(12).toString("base64") },
          },
        },
      ]),
    ).toBe(33);
  });
});
