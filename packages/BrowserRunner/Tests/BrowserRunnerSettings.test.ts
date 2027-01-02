import {
  BrowserRunnerSettings,
  parseNoProxy,
  readBrowserRunnerSettings,
} from "../src/BrowserRunnerSettings";
import {
  MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK,
  MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
} from "../src/SyntheticRuntime/Limits";
import SyntheticMemoryBudgetFitter from "../src/SyntheticRuntime/SyntheticMemoryBudget";

const MEBIBYTE: number = 1024 * 1024;
const GIBIBYTE: number = 1024 * MEBIBYTE;

/*
 * The browser runner reads the synthetic settings the Node probe read, by
 * their names and with their defaults (packages/Probe/Config.ts), so a probe
 * moved to the Rust image keeps its limits.
 */
describe("BrowserRunnerSettings", () => {
  test("listens on 127.0.0.1:4100 and has no key unless told", () => {
    const settings: BrowserRunnerSettings = readBrowserRunnerSettings({}, null);

    expect(settings.bindHost).toBe("127.0.0.1");
    expect(settings.port).toBe(4100);
    expect(settings.key).toBeNull();
    expect(settings.keyFile).toBeNull();
  });

  test("reads where it listens and its key", () => {
    const settings: BrowserRunnerSettings = readBrowserRunnerSettings(
      {
        BIND_HOST: " 0.0.0.0 ",
        PORT: "4200",
        PROBE_BROWSER_RUNNER_KEY: " a-key ",
        PROBE_BROWSER_RUNNER_KEY_FILE: " /run/oneuptime-browser-runner/key ",
      },
      null,
    );

    expect(settings.bindHost).toBe("0.0.0.0");
    expect(settings.port).toBe(4200);
    expect(settings.key).toBe("a-key");
    expect(settings.keyFile).toBe("/run/oneuptime-browser-runner/key");

    // A port that is not one keeps the default, as NumberUtil reads numbers.
    for (const port of ["0", "65536", "port", ""]) {
      expect(readBrowserRunnerSettings({ PORT: port }, null).port).toBe(4100);
    }
  });

  test("has the Node probe's synthetic defaults", () => {
    const settings: BrowserRunnerSettings = readBrowserRunnerSettings(
      {},
      4 * GIBIBYTE,
    );

    expect(settings.maxDiskBytes).toBe(256 * MEBIBYTE);
    expect(settings.maxScreenshotBytesPerCheck).toBe(8 * MEBIBYTE);
    expect(settings.maxScriptTimeoutInMs).toBe(
      MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
    );
    expect(settings.chromiumSandboxEnabled).toBe(false);
    expect(settings.memoryBudget).toEqual(
      SyntheticMemoryBudgetFitter.fit({
        memoryLimitBytes: 4 * GIBIBYTE,
        concurrency: undefined,
        perCheckBytes: undefined,
      }),
    );
    expect(settings.httpProxyUrl).toBeNull();
    expect(settings.httpsProxyUrl).toBeNull();
    expect(settings.noProxy).toEqual([]);
    expect(settings.kubernetesServiceHost).toBeNull();
  });

  test("reads the Node probe's synthetic settings, by their names and bounds", () => {
    const settings: BrowserRunnerSettings = readBrowserRunnerSettings(
      {
        PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "2",
        PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: String(GIBIBYTE),
        PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES: String(128 * MEBIBYTE),
        PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK:
          String(MEBIBYTE),
        PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED: "TRUE",
      },
      null,
    );

    expect(settings.memoryBudget.concurrency).toBe(2);
    expect(settings.memoryBudget.perCheckBytes).toBe(GIBIBYTE);
    expect(settings.maxDiskBytes).toBe(128 * MEBIBYTE);
    expect(settings.maxScreenshotBytesPerCheck).toBe(MEBIBYTE);
    expect(settings.chromiumSandboxEnabled).toBe(true);

    // Out of bounds keeps the default, as the Node probe's Config.ts did.
    const outOfBounds: BrowserRunnerSettings = readBrowserRunnerSettings(
      {
        PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES: String(MEBIBYTE),
        PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK: String(
          MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK + 1,
        ),
        PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED: "yes",
      },
      null,
    );
    expect(outOfBounds.maxDiskBytes).toBe(256 * MEBIBYTE);
    expect(outOfBounds.maxScreenshotBytesPerCheck).toBe(8 * MEBIBYTE);
    expect(outOfBounds.chromiumSandboxEnabled).toBe(false);
  });

  test("follows the probe on private networks unless it is set not to, or projects are billed", () => {
    const allows: (env: NodeJS.ProcessEnv) => boolean = (
      env: NodeJS.ProcessEnv,
    ): boolean => {
      return readBrowserRunnerSettings(env, null).allowPrivateNetworkMonitors;
    };
    const setting: string = "PROBE_ALLOW_PRIVATE_NETWORK_MONITORS";

    // A runner from before it had the setting: the probe's request decides.
    expect(allows({})).toBe(true);
    expect(allows({ [setting]: " " })).toBe(true);
    expect(allows({ [setting]: "true", BILLING_ENABLED: "false" })).toBe(true);

    expect(allows({ [setting]: "false" })).toBe(false);
    expect(allows({ [setting]: "yes" })).toBe(false);
    expect(allows({ BILLING_ENABLED: "true" })).toBe(false);
    expect(allows({ [setting]: "true", BILLING_ENABLED: "true" })).toBe(false);
  });

  test("reads the proxy the Node probe's browsers went through", () => {
    expect(
      readBrowserRunnerSettings(
        {
          HTTP_PROXY_URL: "http://proxy.internal:3128",
          http_proxy: "http://ignored:1",
          HTTPS_PROXY_URL: "http://secure-proxy.internal:3128",
          NO_PROXY: "internal.example, .corp  intranet,,",
        },
        null,
      ),
    ).toMatchObject({
      httpProxyUrl: "http://proxy.internal:3128",
      httpsProxyUrl: "http://secure-proxy.internal:3128",
      noProxy: ["internal.example", ".corp", "intranet"],
    });

    // The conventional names, when OneUptime's are not set.
    expect(
      readBrowserRunnerSettings(
        {
          http_proxy: "http://lower:1",
          HTTPS_PROXY: "http://upper:2",
          no_proxy: "a.example",
        },
        null,
      ),
    ).toMatchObject({
      httpProxyUrl: "http://lower:1",
      httpsProxyUrl: "http://upper:2",
      noProxy: ["a.example"],
    });
    expect(
      readBrowserRunnerSettings({ HTTP_PROXY: "http://upper:1" }, null)
        .httpProxyUrl,
    ).toBe("http://upper:1");
    expect(
      readBrowserRunnerSettings({ https_proxy: "http://lower:2" }, null)
        .httpsProxyUrl,
    ).toBe("http://lower:2");
  });

  test("splits NO_PROXY on commas, then on spaces", () => {
    expect(parseNoProxy(undefined)).toEqual([]);
    expect(parseNoProxy("")).toEqual([]);
    expect(parseNoProxy(" a , b c ,, d ")).toEqual(["a", "b", "c", "d"]);
  });
});
