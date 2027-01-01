import net from "net";
import {
  MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK,
  MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
} from "./SyntheticRuntime/Limits";
import SyntheticMemoryBudgetFitter, {
  SyntheticMemoryBudget,
} from "./SyntheticRuntime/SyntheticMemoryBudget";
import { parseBooleanEnvVar } from "./Utils/EnvParse";
import MemoryUtil from "./Utils/Memory";
import NumberUtil from "./Utils/NumberUtil";

/*
 * THE BROWSER RUNNER'S SETTINGS (#14006).
 *
 * The browser runner is the sidecar the Rust probe hands its synthetic checks
 * to. This process is to those checks what the Node probe was: the supervisor
 * that runs each one in a worker process of its own user, its browser behind
 * the check's egress proxy (Utils/Monitors/SyntheticRuntime). So it reads the
 * synthetic settings the Node probe read, by the same names and with the same
 * defaults, and the proxy the Node probe's browsers went through. It reads
 * none of the probe's other settings: it never talks to OneUptime.
 *
 * Its own: where it listens (BIND_HOST, 127.0.0.1 unless told otherwise, and
 * PORT), and the key a submission must carry (PROBE_BROWSER_RUNNER_KEY, or the
 * file PROBE_BROWSER_RUNNER_KEY_FILE names, which the runner writes a key of
 * its own to when no key is set, for the probe beside it to read).
 */

export const DEFAULT_BIND_HOST: string = "127.0.0.1";
export const DEFAULT_PORT: number = 4100;

export interface BrowserRunnerSettings {
  bindHost: string;
  port: number;
  // The key every submission must carry, when one is set.
  key: string | null;
  // The file the key is in, or is written to when none is set.
  keyFile: string | null;
  memoryBudget: SyntheticMemoryBudget;
  maxDiskBytes: number;
  maxScreenshotBytesPerCheck: number;
  maxScriptTimeoutInMs: number;
  chromiumSandboxEnabled: boolean;
  allowPrivateNetworkMonitors: boolean;
  // The address of this cluster's Kubernetes API server, which no check may reach.
  kubernetesServiceHost: string | null;
  httpProxyUrl: string | null;
  httpsProxyUrl: string | null;
  noProxy: Array<string>;
}

// The Node probe's NO_PROXY list (packages/Probe/Config.ts): split on commas, then on spaces.
export function parseNoProxy(raw: string | undefined): Array<string> {
  if (!raw) {
    return [];
  }

  return raw
    .split(",")
    .map((value: string) => {
      return value.trim();
    })
    .reduce<Array<string>>((accumulator: Array<string>, current: string) => {
      if (!current) {
        return accumulator;
      }

      return accumulator.concat(
        current.split(/\s+/).filter((item: string) => {
          return item.length > 0;
        }),
      );
    }, []);
}

/*
 * Whether this runner lets a check reach a private network when the probe asks
 * for it. The probe decides, and its request carries the key, so a runner
 * without the setting follows the probe: one started before it had the setting
 * is given none. It refuses where the setting is false, or is not a switch,
 * and wherever projects are billed.
 */
function readAllowPrivateNetworkMonitors(env: NodeJS.ProcessEnv): boolean {
  if (parseBooleanEnvVar("BILLING_ENABLED", false, { env })) {
    return false;
  }

  const isSet: boolean = Boolean(
    (env["PROBE_ALLOW_PRIVATE_NETWORK_MONITORS"] || "").trim(),
  );

  return (
    !isSet ||
    parseBooleanEnvVar("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", false, { env })
  );
}

/*
 * Kubernetes gives every container the address of its API server. Some clusters
 * give a name instead: then there is no address to refuse.
 */
function readKubernetesServiceHost(env: NodeJS.ProcessEnv): string | null {
  const host: string = (env["KUBERNETES_SERVICE_HOST"] || "")
    .trim()
    .replace(/^\[|\]$/g, "");

  return net.isIP(host) === 0 ? null : host;
}

export function readBrowserRunnerSettings(
  env: NodeJS.ProcessEnv = process.env,
  memoryLimitBytes: number | null = MemoryUtil.getContainerMemoryLimitInBytes(),
): BrowserRunnerSettings {
  return {
    bindHost: (env["BIND_HOST"] || "").trim() || DEFAULT_BIND_HOST,
    port: NumberUtil.parseNumberWithDefault({
      value: env["PORT"],
      defaultValue: DEFAULT_PORT,
      min: 1,
      max: 65535,
    }),
    key: (env["PROBE_BROWSER_RUNNER_KEY"] || "").trim() || null,
    keyFile: (env["PROBE_BROWSER_RUNNER_KEY_FILE"] || "").trim() || null,
    memoryBudget: SyntheticMemoryBudgetFitter.fit({
      memoryLimitBytes,
      concurrency: env["PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY"],
      perCheckBytes: env["PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES"],
    }),
    maxDiskBytes: NumberUtil.parseNumberWithDefault({
      value: env["PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES"],
      defaultValue: 256 * 1024 * 1024,
      min: 64 * 1024 * 1024,
    }),
    maxScreenshotBytesPerCheck: NumberUtil.parseNumberWithDefault({
      value: env["PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK"],
      defaultValue: 8 * 1024 * 1024,
      min: 0,
      max: MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK,
    }),
    maxScriptTimeoutInMs: MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
    chromiumSandboxEnabled: parseBooleanEnvVar(
      "PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED",
      false,
      { env },
    ),
    allowPrivateNetworkMonitors: readAllowPrivateNetworkMonitors(env),
    kubernetesServiceHost: readKubernetesServiceHost(env),
    httpProxyUrl:
      env["HTTP_PROXY_URL"] || env["http_proxy"] || env["HTTP_PROXY"] || null,
    httpsProxyUrl:
      env["HTTPS_PROXY_URL"] ||
      env["https_proxy"] ||
      env["HTTPS_PROXY"] ||
      null,
    noProxy: parseNoProxy(env["NO_PROXY"] || env["no_proxy"] || undefined),
  };
}
