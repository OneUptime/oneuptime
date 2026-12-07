// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import ping from "ping";
import {
  DEVICE_POLLS_AT_ONCE,
  DevicePollConfig,
  fetchAndPollWhileDue,
  resetDevicePollRunInProgress,
  whenDevicePollsSettle,
} from "../../../Jobs/NetworkDevice/FetchList";
import NetworkDeviceBatchPing from "../../../Utils/NetworkDevice/NetworkDeviceBatchPing";
import NetworkDeviceResponseBatcher from "../../../Utils/NetworkDevice/NetworkDeviceResponseBatcher";

/*
 * The devices a fetch hands out are pinged from one fping (OneUptime issue
 * #12650), through the poll job's real path: the fetch, the polls it starts
 * in their slots, each poll's PingMonitor.checkReachability, the batch, and
 * the reports. Every poll used to fork the OS ping for its device - twice
 * for one that answered neither echo.
 *
 * A script stands in for fping, first on PATH, and ping.promise.probe is
 * spied on: neither the network nor the OS ping is used.
 */

const temporaryDirectories: Array<string> = [];
const originalPath: string | undefined = process.env["PATH"];
// What the probe gives fping before the addresses: -4 -C 2 -p 1000 -t 5000 -i 1.
const OPTION_ARGUMENTS: number = 9;

let probeSpy: SpyInstance<typeof ping.promise.probe>;
// API.fetch as spyOn reads it: its type parameter at its constraint.
let fetchSpy: SpyInstance<
  (...args: Parameters<typeof API.fetch>) => ReturnType<typeof API.fetch>
>;
let handedOut: Array<DevicePollConfig>;

function pingOnlyDevice(index: number): DevicePollConfig {
  return {
    networkDeviceId: `device-${index}`,
    projectId: "project-1",
    hostname: `10.20.0.${index}`,
    pollMode: "ping",
    collectEndpoints: false,
  } as unknown as DevicePollConfig;
}

beforeEach(() => {
  resetDevicePollRunInProgress();
  NetworkDeviceBatchPing.reset();
  NetworkDeviceResponseBatcher.resetForTesting();
  NetworkDeviceResponseBatcher.configure({ flushIntervalMs: 0, maxRetries: 0 });
  jest.spyOn(os, "platform").mockReturnValue("linux");
  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return logger;
    });
  }

  handedOut = [];
  fetchSpy = jest.spyOn(API, "fetch").mockImplementation((async (request: {
    url: { toString: () => string };
  }) => {
    if (request.url.toString().endsWith("/probe/network-device/list")) {
      const devices: Array<DevicePollConfig> = handedOut;
      handedOut = [];
      return { data: { devices, isFullBatch: false } };
    }

    return { data: {} };
  }) as never);

  probeSpy = jest.spyOn(ping.promise, "probe").mockResolvedValue({
    inputHost: "",
    host: "",
    numeric_host: "",
    alive: false,
    output: "From 10.20.0.254 icmp_seq=1 Destination Host Unreachable",
    time: "unknown",
    times: [],
    min: "unknown",
    max: "unknown",
    avg: "unknown",
    stddev: "unknown",
    packetLoss: "100.000",
  });
});

afterEach(async () => {
  await whenDevicePollsSettle();
  resetDevicePollRunInProgress();
  NetworkDeviceResponseBatcher.resetForTesting();
  NetworkDeviceBatchPing.reset();
  jest.restoreAllMocks();

  if (originalPath === undefined) {
    delete process.env["PATH"];
  } else {
    process.env["PATH"] = originalPath;
  }

  for (const directory of temporaryDirectories.splice(0)) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

/*
 * Puts a stand-in fping first on PATH. Each run keeps its addresses in a
 * file of its own, then runs `body` with them as "$@".
 */
function installFping(body: string): string {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "device-poll-fping-"),
  );
  temporaryDirectories.push(directory);
  fs.writeFileSync(
    path.join(directory, "fping"),
    [
      "#!/bin/sh",
      `shift ${OPTION_ARGUMENTS}`,
      `printf "%s\\n" "$@" > "$(mktemp '${directory}/run.XXXXXX')"`,
      body,
    ].join("\n") + "\n",
    { mode: 0o755 },
  );
  process.env["PATH"] = `${directory}:${originalPath || ""}`;
  return directory;
}

function fpingRuns(directory: string): Array<Array<string>> {
  return fs
    .readdirSync(directory)
    .filter((name: string) => {
      return name.startsWith("run.");
    })
    .map((name: string): Array<string> => {
      return fs
        .readFileSync(path.join(directory, name), "utf8")
        .split("\n")
        .filter((address: string) => {
          return address !== "";
        });
    });
}

// What the probe reported for each device, by id.
function reports(): Map<string, JSONObject> {
  const byDevice: Map<string, JSONObject> = new Map<string, JSONObject>();

  for (const call of fetchSpy.mock.calls) {
    const request: JSONObject = call[0] as unknown as JSONObject;

    if (
      !String(request["url"]).endsWith(
        "/probe/network-device/response/ingest-batch",
      )
    ) {
      continue;
    }

    for (const report of ((request["data"] as JSONObject)["responses"] ||
      []) as Array<JSONObject>) {
      byDevice.set(String(report["networkDeviceId"]), report);
    }
  }

  return byDevice;
}

async function pollWhatIsDue(devices: Array<DevicePollConfig>): Promise<void> {
  handedOut = devices;
  await fetchAndPollWhileDue();
  await whenDevicePollsSettle();
  await NetworkDeviceResponseBatcher.flush();
}

describe("the devices a fetch hands out", () => {
  test("are pinged from one fping, not one ping process each", async () => {
    const directory: string = installFping(
      [
        'for a in "$@"; do echo "$a : [0], 64 bytes, 0.512 ms (0.512 avg, 0% loss)"; done',
        'for a in "$@"; do echo "$a : [1], 64 bytes, 0.734 ms (0.623 avg, 0% loss)"; done',
        "exit 0",
      ].join("\n"),
    );
    const devices: Array<DevicePollConfig> = Array.from(
      { length: Math.min(DEVICE_POLLS_AT_ONCE, 10) },
      (_value: unknown, index: number): DevicePollConfig => {
        return pingOnlyDevice(index + 1);
      },
    );

    await pollWhatIsDue(devices);

    expect(fpingRuns(directory)).toEqual([
      devices.map((device: DevicePollConfig): string => {
        return device.hostname as string;
      }),
    ]);
    expect(probeSpy).not.toHaveBeenCalled();

    const reported: Map<string, JSONObject> = reports();
    expect(reported.size).toBe(devices.length);
    for (const device of devices) {
      const report: JSONObject = reported.get(device.networkDeviceId)!;
      expect(report["isOnline"]).toBe(true);
      expect(report["pingResponse"]).toEqual({
        isOnline: true,
        avgRttMs: 0.623,
        packetLossPercent: 0,
        failureCause: "",
      });
    }
  });

  test("a device that answered neither echo is pinged once more with ping, which says why", async () => {
    installFping(
      [
        'for a in "$@"; do',
        '  if [ "$a" = "10.20.0.2" ]; then',
        '    echo "$a : [0], timed out (NaN avg, 100% loss)"',
        '    echo "$a : [1], timed out (NaN avg, 100% loss)"',
        "  else",
        '    echo "$a : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        '    echo "$a : [1], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        "  fi",
        "done",
        "exit 1",
      ].join("\n"),
    );

    await pollWhatIsDue([1, 2, 3].map(pingOnlyDevice));

    expect(probeSpy).toHaveBeenCalledTimes(1);
    expect(probeSpy.mock.calls[0]![0]).toBe("10.20.0.2");

    const reported: Map<string, JSONObject> = reports();
    expect(reported.get("device-1")!["isOnline"]).toBe(true);
    expect(reported.get("device-3")!["isOnline"]).toBe(true);

    const silent: JSONObject = reported.get("device-2")!;
    expect(silent["isOnline"]).toBe(false);
    expect(
      String((silent["pingResponse"] as JSONObject)["failureCause"]),
    ).not.toBe("");
  });

  test("a probe without fping pings each device with ping, as it always did", async () => {
    const empty: string = fs.mkdtempSync(path.join(os.tmpdir(), "no-fping-"));
    temporaryDirectories.push(empty);
    process.env["PATH"] = empty;

    await pollWhatIsDue([1, 2, 3].map(pingOnlyDevice));

    // Neither answered ping: two tries each, as before.
    expect(probeSpy).toHaveBeenCalledTimes(6);
    expect(reports().size).toBe(3);
  });
});
