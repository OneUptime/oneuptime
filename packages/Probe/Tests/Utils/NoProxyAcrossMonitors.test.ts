// The probe's environment, set before anything imports Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
process.env["HTTP_PROXY_URL"] = "http://proxy.internal:3128";
process.env["HTTPS_PROXY_URL"] = "http://proxy.internal:3129";
process.env["NO_PROXY"] =
  "10.0.0.0/8,fd00::/8,.internal.example.com,api.example.com:8443,secure.example.com:443,10.*,api.internal:http";
delete process.env["PROBE_ALLOW_PRIVATE_NETWORK_MONITORS"];

import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { NO_PROXY } from "../../Config";
import ProxyConfig from "../../Utils/ProxyConfig";
import HttpMonitorRequest, {
  PreparedHttpMonitorRequest,
} from "../../Utils/Monitors/HttpMonitorRequest";
import SslMonitor from "../../Utils/Monitors/MonitorTypes/SslMonitor";
import SyntheticEgressProxy from "../../Utils/Monitors/SyntheticRuntime/SyntheticEgressProxy";
import { SYNTHETIC_RUNTIME_CONTROLLER_HOST } from "../../Utils/Monitors/SyntheticRuntime/ControllerOrigin";
import DataSourceEgressGuard, {
  ResolvedAddress,
} from "Common/Server/Utils/DataSource/EgressGuard";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import { HttpProxyAgent } from "http-proxy-agent";
import { HttpsProxyAgent } from "https-proxy-agent";
import type { RequestOptions } from "https";
import net from "net";

/*
 * ONE NO_PROXY, ONE DECISION, ON EVERY MONITOR OF A PROBE (#12965).
 *
 * The chart's example for a probe's noProxy ends in 10.0.0.0/8. Website,
 * API and SSL monitors read host names alone, so each check of a 10.x
 * address went to the proxy, which usually cannot reach it, while a
 * Synthetic monitor of the same address went directly, and the probe said
 * nothing of the entry it did not read. This probe runs with that
 * NO_PROXY, two entries it cannot read, and a proxy for each scheme.
 */

const PROXY_FOR_HTTPS: string = "http://proxy.internal:3129";
// A documentation address (RFC 5737) for a target named by host name.
const NAMED_TARGET_ADDRESS: ResolvedAddress = {
  address: "203.0.113.10",
  family: 4,
};

let warned: Array<Array<unknown>> = [];
let noted: Array<string> = [];

beforeAll(() => {
  const warn: SpyInstance<typeof logger.warn> = jest
    .spyOn(logger, "warn")
    .mockImplementation((): void => {});
  const info: SpyInstance<typeof logger.info> = jest
    .spyOn(logger, "info")
    .mockImplementation((): void => {});

  ProxyConfig.configure();

  warned = warn.mock.calls.map((call: Array<unknown>): Array<unknown> => {
    return [...call];
  });
  noted = info.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
  warn.mockRestore();
  info.mockRestore();
});

afterEach(() => {
  jest.restoreAllMocks();
});

// The egress guard approves the target, at the address it resolved to.
function allow(target: string): void {
  const url: URL = new URL(target);
  const host: string = HostAddressUtil.stripBrackets(url.hostname);
  const address: ResolvedAddress = net.isIP(host)
    ? { address: host, family: net.isIP(host) }
    : NAMED_TARGET_ADDRESS;

  jest.spyOn(DataSourceEgressGuard, "assertUrlAllowed").mockResolvedValue({
    url,
    addresses: [address],
  });
}

// Website and API monitors: the request HttpMonitorRequest prepares.
async function websiteGoesDirect(target: string): Promise<boolean> {
  allow(target);

  const prepared: PreparedHttpMonitorRequest =
    await HttpMonitorRequest.prepare(target);
  const agent: unknown =
    new URL(target).protocol === "https:"
      ? prepared.httpsAgent
      : prepared.httpAgent;

  return !(agent instanceof HttpsProxyAgent || agent instanceof HttpProxyAgent);
}

// SSL Certificate monitors: the options SslMonitor connects with.
function sslGoesDirect(target: string): boolean {
  const url: URL = new URL(target);
  const options: RequestOptions = (
    SslMonitor as unknown as {
      getOptions: (
        host: string,
        port: number,
        rejectUnauthorized: boolean,
      ) => RequestOptions;
    }
  ).getOptions(
    HostAddressUtil.stripBrackets(url.hostname),
    Number(url.port) || 443,
    true,
  );

  return !(
    options.agent instanceof HttpsProxyAgent ||
    options.agent instanceof HttpProxyAgent
  );
}

/*
 * Synthetic monitors: the egress proxy their browser goes out through,
 * handed the list SyntheticMonitor hands it (SyntheticMonitor.test.ts), and
 * asked as a browser asks it: a CONNECT to host:port for https.
 */
function syntheticGoesDirect(target: string): boolean {
  const url: URL = new URL(target);
  const egress: SyntheticEgressProxy = new SyntheticEgressProxy({
    upstreamProxy: {
      server: PROXY_FOR_HTTPS,
      bypass: [SYNTHETIC_RUNTIME_CONTROLLER_HOST, ...NO_PROXY].join(","),
    },
  });
  const asked: URL =
    url.protocol === "https:"
      ? new URL(`https://${url.host}/`)
      : new URL(url.toString());

  return (
    (
      egress as unknown as { getUpstreamFor: (url: URL) => URL | null }
    ).getUpstreamFor(asked) === null
  );
}

describe("a probe with NO_PROXY=10.0.0.0/8 behind a proxy", () => {
  test("connects an API monitor of https://10.1.2.3/health directly", async () => {
    allow("https://10.1.2.3/health");

    const prepared: PreparedHttpMonitorRequest =
      await HttpMonitorRequest.prepare("https://10.1.2.3/health");

    expect(prepared.httpsAgent).toBeDefined();
    expect(prepared.httpsAgent).not.toBeInstanceOf(HttpsProxyAgent);
    expect(prepared.url.toString()).toBe("https://10.1.2.3/health");
    expect(ProxyConfig.getHttpsProxyAgent("https://10.1.2.3/health")).toBe(
      null,
    );
  });

  test("still sends an address outside the range through the proxy", async () => {
    expect(await websiteGoesDirect("https://11.1.2.3/health")).toBe(false);
  });
});

describe("Website, API, SSL Certificate and Synthetic monitors", () => {
  test.each([
    ["https://10.1.2.3/health", true],
    ["https://11.1.2.3/health", false],
    ["https://[fd00::5]/health", true],
    ["https://[2001:db8::5]/health", false],
    ["https://app.internal.example.com/health", true],
    ["https://internal.example.com/health", true],
    ["https://api.example.com:8443/health", true],
    ["https://api.example.com/health", false],
    // The SSL monitor asked for the bare host, read as port 80.
    ["https://secure.example.com/health", true],
    ["https://example.com/health", false],
  ])(
    "decide alike for %p: directly, %p",
    async (target: string, direct: boolean) => {
      expect({
        website: await websiteGoesDirect(target),
        ssl: sslGoesDirect(target),
        synthetic: syntheticGoesDirect(target),
      }).toEqual({ website: direct, ssl: direct, synthetic: direct });
    },
  );

  test.each([
    ["http://10.1.2.3:8080/health", true],
    ["http://11.1.2.3:8080/health", false],
    ["http://app.internal.example.com/health", true],
  ])(
    "decide alike for %p over http: directly, %p",
    async (target: string, direct: boolean) => {
      expect({
        website: await websiteGoesDirect(target),
        synthetic: syntheticGoesDirect(target),
      }).toEqual({ website: direct, synthetic: direct });
    },
  );
});

describe("the probe's log when it starts", () => {
  test("warns of each NO_PROXY entry it ignores, whatever LOG_LEVEL says", () => {
    expect(warned).toEqual([
      [
        'Ignoring NO_PROXY entry "10.*": a "*" stands for every name only at the start of an entry, as in *.example.com. Write addresses as a range, such as 10.0.0.0/8.',
        OPERATOR_NOTICE,
      ],
      [
        'Ignoring NO_PROXY entry "api.internal:http": "http" is not a port number from 1 to 65535.',
        OPERATOR_NOTICE,
      ],
    ]);
  });

  test("says a range names addresses, not the names that resolve into it", () => {
    expect(noted).toEqual(
      expect.arrayContaining([
        '  NO_PROXY entry "10.0.0.0/8" is an address range: it matches a monitor whose URL holds an address in it, not a host name that resolves into it. List such names too.',
        '  NO_PROXY entry "fd00::/8" is an address range: it matches a monitor whose URL holds an address in it, not a host name that resolves into it. List such names too.',
      ]),
    );
  });
});
