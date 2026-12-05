// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import NetFlowReceiver from "../../Services/NetFlowReceiver";
import SyslogReceiver from "../../Services/SyslogReceiver";
import ProbeResponseBatcher from "../../Utils/Monitors/ProbeResponseBatcher";
import FlowAddressNamer from "../../Utils/NetFlow/FlowAddressNamer";
import FlowAggregator from "../../Utils/NetFlow/FlowAggregator";
import NetworkDeviceResponseBatcher, {
  NetworkDevicePollReport,
} from "../../Utils/NetworkDevice/NetworkDeviceResponseBatcher";
import ProbeUploadBody, {
  PROBE_UPLOAD_GZIP_MIN_BYTES,
} from "../../Utils/ProbeUploadBody";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ProbeConnectionRefusals } from "Common/Types/Probe/ProbeConnectionRefusals";
import ProbeKeyHeaders from "Common/Types/Probe/ProbeKeyHeaders";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";
import GracefulShutdown from "Common/Server/Utils/GracefulShutdown";
import logger from "Common/Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import zlib from "zlib";

/*
 * A PROBE'S BATCHES GO GZIP-COMPRESSED (#12304).
 *
 * Check results, device polls, syslog and flows - JSON of response bodies,
 * SNMP values and log lines - go gzip-compressed once a batch's JSON
 * reaches 8 KB, with the probe's id and key in their headers as well as in
 * their JSON. A OneUptime older than the probe reads such a batch as a body
 * without a key and answers 400: the batch is sent again at once, as every
 * batch went before, and none of it is lost. Here, through each of the four
 * uploaders as it runs.
 */

const PROBE_ID: string = "11111111-2222-3333-4444-555555555555";
const PROBE_KEY: string = "test-probe-key";
const SOURCE_IP: string = "10.0.0.99";

// A line of a switch's log, as long as a syslog message or an SNMP value can be.
const LONG_TEXT: string =
  "%LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to up ".repeat(
    6,
  );

type SyslogInternals = {
  handleLine: (line: string, sourceIpAddress: string) => void;
  flush: () => Promise<void>;
  buffer: Array<unknown>;
  bufferedCharacters: number;
  isFlushing: boolean;
  forwardedThisMinute: number;
  minuteWindowStartedAt: number;
};

type FlowInternals = {
  flush: () => Promise<void>;
  aggregator: FlowAggregator;
  isFlushing: boolean;
  namer: FlowAddressNamer;
};

const syslog: SyslogInternals = SyslogReceiver as unknown as SyslogInternals;
const flows: FlowInternals = NetFlowReceiver as unknown as FlowInternals;

// eslint-disable-next-line @typescript-eslint/typedef
let fetch = jest.spyOn(API, "fetch");
let errorSpy: SpyInstance<typeof logger.error>;

function checkResult(index: number): ProbeMonitorResponse {
  return {
    monitorId: ObjectID.generate(),
    projectId: ObjectID.generate(),
    monitorStepId: new ObjectID(
      `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`,
    ),
    probeId: new ObjectID(PROBE_ID),
    monitoredAt: new Date("2026-12-03T12:00:00Z"),
    isOnline: true,
    failureCause: "",
    responseBody: `<html><body><pre>${LONG_TEXT}</pre>${index}</body></html>`,
  };
}

function devicePoll(index: number): NetworkDevicePollReport {
  return {
    networkDeviceId: `device-${index}`,
    isOnline: true,
    pollMode: "snmp",
    pingResponse: {
      isOnline: true,
      avgRttMs: 1.5,
      packetLossPercent: 0,
      failureCause: "",
    },
    snmpResponse: {
      isOnline: true,
      responseTimeInMs: 25,
      failureCause: "",
      oidResponses: [
        { oid: "1.3.6.1.2.1.1.1.0", value: LONG_TEXT, type: "OctetString" },
      ],
    },
    monitoredAt: "2026-12-03T12:00:00.000Z",
  };
}

// What went wrong: the batchers' rejections.
async function rejectionsOf(
  delivered: Array<Promise<void>>,
): Promise<Array<string>> {
  const settled: Array<PromiseSettledResult<void>> =
    await Promise.allSettled(delivered);

  return settled
    .filter((result: PromiseSettledResult<void>): boolean => {
      return result.status === "rejected";
    })
    .map((result: PromiseSettledResult<void>): string => {
      return String((result as PromiseRejectedResult).reason);
    });
}

// What went wrong: the receivers' logged errors.
function loggedErrors(): Array<string> {
  return errorSpy.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

interface Uploader {
  name: string;
  route: string;
  // The list a batch carries its items in.
  listKey: string;
  items: number;
  // Fills one batch of `items` and sends it; resolves to what went wrong.
  send: () => Promise<Array<string>>;
}

const UPLOADERS: Array<Uploader> = [
  {
    name: "check results (ProbeResponseBatcher)",
    route: "/probe/response/ingest-batch",
    listKey: "probeMonitorResponses",
    items: 20,
    send: async (): Promise<Array<string>> => {
      ProbeResponseBatcher.configure({
        batchSize: 20,
        flushIntervalMs: 60_000,
      });

      return rejectionsOf(
        Array.from({ length: 20 }, (_unused: unknown, index: number) => {
          return ProbeResponseBatcher.enqueue({
            result: checkResult(index),
            what: `monitor ${index}`,
          });
        }),
      );
    },
  },
  {
    name: "device polls (NetworkDeviceResponseBatcher)",
    route: "/probe/network-device/response/ingest-batch",
    listKey: "responses",
    items: 20,
    send: async (): Promise<Array<string>> => {
      NetworkDeviceResponseBatcher.configure({
        batchSize: 20,
        flushIntervalMs: 60_000,
      });

      return rejectionsOf(
        Array.from({ length: 20 }, (_unused: unknown, index: number) => {
          return NetworkDeviceResponseBatcher.enqueue({
            report: devicePoll(index),
          });
        }),
      );
    },
  },
  {
    name: "syslog (SyslogReceiver)",
    route: "/probe/syslog",
    listKey: "syslogMessages",
    items: 30,
    send: async (): Promise<Array<string>> => {
      syslog.isFlushing = true; // Hold the automatic flush back while filling.

      for (let index: number = 0; index < 30; index++) {
        syslog.forwardedThisMinute = 0;
        syslog.handleLine(`<13>${LONG_TEXT}${index}`, SOURCE_IP);
      }

      syslog.isFlushing = false;
      await syslog.flush();

      return loggedErrors();
    },
  },
  {
    name: "flows (NetFlowReceiver)",
    route: "/probe/network-flow",
    listKey: "flowRecords",
    items: 80,
    send: async (): Promise<Array<string>> => {
      for (let index: number = 0; index < 80; index++) {
        flows.aggregator.add({
          exporterIpAddress: "10.0.0.1",
          sourceIpAddress: "10.0.0.5",
          destinationIpAddress: "10.0.0.6",
          sourcePort: 0,
          destinationPort: index + 1,
          protocolNumber: 17,
          octets: 100,
          packets: 1,
          flowStartAt: new Date("2026-12-03T12:00:00Z"),
          flowEndAt: new Date("2026-12-03T12:00:05Z"),
        });
      }

      await flows.flush();

      return loggedErrors();
    },
  },
];

// The text of a gzip-compressed upload, inflated.
function inflatedText(data: unknown): string {
  expect(Buffer.isBuffer(data)).toBe(true);

  return zlib.gunzipSync(data as Buffer).toString("utf8");
}

beforeEach(() => {
  ProbeUploadBody.resetForTests();
  ProbeResponseBatcher.resetForTesting();
  NetworkDeviceResponseBatcher.resetForTesting();

  fetch = jest
    .spyOn(API, "fetch")
    .mockResolvedValue(new HTTPResponse(200, { result: "ok" }, {}) as never);
  jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
  jest.spyOn(GracefulShutdown, "registerHandler").mockImplementation(() => {});
  errorSpy = jest
    .spyOn(logger, "error")
    .mockImplementation((() => {}) as never);
  jest.spyOn(logger, "warn").mockImplementation((() => {}) as never);
  jest.spyOn(logger, "info").mockImplementation((() => {}) as never);
  jest.spyOn(logger, "debug").mockImplementation((() => {}) as never);

  // The receivers' statics are process-wide; every test starts afresh.
  syslog.buffer = [];
  syslog.bufferedCharacters = 0;
  syslog.isFlushing = false;
  syslog.forwardedThisMinute = 0;
  syslog.minuteWindowStartedAt = Date.now();

  flows.aggregator = new FlowAggregator(15000);
  flows.isFlushing = false;
  // No name lookups: they would ask this machine's resolver.
  flows.namer = FlowAddressNamer.create({
    isEnabled: false,
    isPrivateLookupAllowed: true,
    maxLookupsPerMinute: 300,
    servers: [],
  });
});

afterEach(() => {
  ProbeResponseBatcher.resetForTesting();
  NetworkDeviceResponseBatcher.resetForTesting();
  ProbeUploadBody.resetForTests();
  jest.restoreAllMocks();
});

describe("a probe's batches of 8 KB and more", () => {
  describe.each(UPLOADERS)("$name", (uploader: Uploader) => {
    test("go gzip-compressed, with the probe's id and key in their headers: inflated, the JSON they always were", async () => {
      expect(await uploader.send()).toEqual([]);
      expect(fetch).toHaveBeenCalledTimes(1);

      const request: Parameters<typeof API.fetch>[0] = fetch.mock.calls[0]![0];
      const text: string = inflatedText(request.data);
      const sent: JSONObject = JSON.parse(text) as JSONObject;

      expect(request.url.toString()).toBe(
        `https://oneuptime.example.com/probe-ingest${uploader.route}`,
      );
      expect(request.headers).toEqual({
        "Content-Type": "application/json",
        "Content-Encoding": "gzip",
        ...ProbeKeyHeaders.build({ probeId: PROBE_ID, probeKey: PROBE_KEY }),
      });
      expect(Buffer.byteLength(text)).toBeGreaterThanOrEqual(
        PROBE_UPLOAD_GZIP_MIN_BYTES,
      );
      expect(sent["probeId"]).toBe(PROBE_ID);
      expect(sent["probeKey"]).toBe(PROBE_KEY);
      expect(sent[uploader.listKey]).toHaveLength(uploader.items);
    });

    test("answered 400 by a OneUptime older than the probe, the batch goes again at once, as it always went: nothing lost", async () => {
      fetch.mockResolvedValueOnce(
        new HTTPErrorResponse(
          400,
          { message: ProbeConnectionRefusals.missingIdOrKey },
          {},
        ) as never,
      );

      expect(await uploader.send()).toEqual([]);
      expect(fetch).toHaveBeenCalledTimes(2);

      const compressed: Parameters<typeof API.fetch>[0] =
        fetch.mock.calls[0]![0];
      const uncompressed: Parameters<typeof API.fetch>[0] =
        fetch.mock.calls[1]![0];

      expect(compressed.headers?.["Content-Encoding"]).toBe("gzip");
      expect(uncompressed.headers).toEqual({});
      expect(Buffer.isBuffer(uncompressed.data)).toBe(false);
      expect(uncompressed.url.toString()).toBe(compressed.url.toString());

      // The same batch, to the character.
      expect(inflatedText(compressed.data)).toBe(
        JSON.stringify(uncompressed.data),
      );
      expect((uncompressed.data as JSONObject)[uploader.listKey]).toHaveLength(
        uploader.items,
      );
    });
  });
});
