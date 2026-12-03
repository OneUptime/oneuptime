// Set required env vars before importing the receivers (which import Config.ts)
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
// ProbeAPIRequest stamps every forward with the probe's identity.
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

/*
 * Common's API sends every request with Common's own copy of axios, so that
 * is the copy mocked here - its request function only, keeping its helpers
 * (axios.isAxiosError). SimulatedIngest answers through it.
 */
jest.mock("Common/node_modules/axios", () => {
  return Object.assign(
    jest.fn(),
    jest.requireActual("Common/node_modules/axios"),
  );
});

import NetFlowReceiver from "../../Services/NetFlowReceiver";
import SnmpTrapReceiver from "../../Services/SnmpTrapReceiver";
import SyslogReceiver from "../../Services/SyslogReceiver";
import FlowAddressNamer from "../../Utils/NetFlow/FlowAddressNamer";
import FlowAggregator from "../../Utils/NetFlow/FlowAggregator";
import SimulatedIngest from "../TestingUtils/SimulatedIngest";
import { JSONObject } from "Common/Types/JSON";
import SyslogMessage from "Common/Types/Syslog/SyslogMessage";
import SnmpTrap from "Common/Types/Monitor/SnmpMonitor/SnmpTrap";
import logger from "Common/Server/Utils/Logger";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * How hard the syslog receiver, the flow collector and the trap receiver
 * try to hand OneUptime what they heard - driven through the REAL API.fetch,
 * with the options each one builds, against a OneUptime that answers what
 * each test says (SimulatedIngest).
 *
 * Each forward gets two more tries, and one attempt's time (30 seconds) for
 * all of them, waits included. What that buys is what these tests hold:
 *
 *  - A failure that comes back fast - a 503 because OneUptime could not
 *    store what it was sent, a connection refused while it restarts - is
 *    sent again, up to twice.
 *  - An attempt that timed out is never sent again. OneUptime may have
 *    stored it and been slow to say so, and a second copy would be stored
 *    too: every syslog line twice, every conversation counted twice.
 *  - Whatever still fails is logged, and dropped.
 */

type SyslogInternals = {
  handleLine: (line: string, sourceIpAddress: string) => void;
  flush: () => Promise<void>;
  buffer: Array<SyslogMessage>;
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

// The forward the trap listener hands every trap it takes (settings.forward).
type TrapForward = {
  forwardToOneUptime: (trap: SnmpTrap) => Promise<void>;
};

const SOURCE_IP: string = "10.0.0.99";
const LINK_DOWN_OID: string = "1.3.6.1.6.3.1.1.5.3";

const transport: jest.Mock = jest.requireMock("Common/node_modules/axios");

const syslog: SyslogInternals = SyslogReceiver as unknown as SyslogInternals;
const flows: FlowInternals = NetFlowReceiver as unknown as FlowInternals;
const traps: TrapForward = SnmpTrapReceiver as unknown as TrapForward;

let simulation: SimulatedIngest;
let errorSpy: jest.SpyInstance;

// What the receivers logged as an error.
function loggedErrors(): Array<string> {
  return errorSpy.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

function hearSyslog(count: number): void {
  syslog.isFlushing = true; // Hold the automatic flush back while filling.

  for (let index: number = 0; index < count; index++) {
    syslog.forwardedThisMinute = 0;
    syslog.handleLine(`<13>message ${index}`, SOURCE_IP);
  }

  syslog.isFlushing = false;
}

function hearFlows(count: number): void {
  for (let index: number = 0; index < count; index++) {
    flows.aggregator.add({
      exporterIpAddress: "10.0.0.1",
      sourceIpAddress: "10.0.0.5",
      destinationIpAddress: "10.0.0.6",
      sourcePort: 0,
      destinationPort: index + 1,
      protocolNumber: 17,
      octets: 100,
      packets: 1,
      flowStartAt: new Date(),
      flowEndAt: new Date(),
    });
  }
}

function linkDownTrap(): SnmpTrap {
  return {
    sourceIpAddress: SOURCE_IP,
    trapOid: LINK_DOWN_OID,
    snmpVersion: "v2c",
    community: "public",
    receivedAt: new Date(),
    varbinds: [{ oid: "1.3.6.1.6.3.1.1.4.1.0", value: LINK_DOWN_OID }],
  };
}

function sentSyslogMessages(attemptIndex: number): number {
  return (
    (simulation.attempts[attemptIndex]!.body as JSONObject)[
      "syslogMessages"
    ] as Array<unknown>
  ).length;
}

beforeEach(() => {
  simulation = SimulatedIngest.install(transport);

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
  jest.restoreAllMocks();
  transport.mockReset();
});

describe("the syslog receiver's forward", () => {
  test("a batch OneUptime answers 503 to is sent twice more, then logged and dropped", async () => {
    hearSyslog(1);
    simulation.answer({
      kind: "error",
      statusCode: 503,
      message: "The syslog queue is not available",
    });

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(3);
    expect(simulation.waitsInMs).toEqual([1500, 3000]);
    expect(loggedErrors()).toEqual([
      "Syslog receiver failed to forward a batch of 1 message(s): OneUptime answered HTTP 503 - The syslog queue is not available.",
    ]);
    expect(syslog.buffer).toHaveLength(0);
    expect(syslog.isFlushing).toBe(false);
  });

  test("every attempt carries the same batch, to the same route, with the 30-second deadline", async () => {
    hearSyslog(2);
    simulation.answer({ kind: "error", statusCode: 503 });

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(3);

    for (const attempt of simulation.attempts) {
      expect(attempt.url).toBe(
        "https://oneuptime.example.com/probe-ingest/probe/syslog",
      );
      expect(attempt.timeoutInMs).toBe(30000);
      expect(attempt.data).toEqual(simulation.attempts[0]!.data);
    }
  });

  test("a batch stored on a later try is not logged as lost", async () => {
    hearSyslog(1);
    simulation.answer({ kind: "error", statusCode: 503 }, { kind: "stored" });

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(2);
    expect(loggedErrors()).toEqual([]);
  });

  test("OneUptime refusing connections while it restarts is ridden out when it is back in time", async () => {
    hearSyslog(1);
    simulation.answer(
      { kind: "refused" },
      { kind: "refused" },
      { kind: "stored" },
    );

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(3);
    expect(loggedErrors()).toEqual([]);
  });

  test("an attempt that timed out is never sent again: OneUptime may have stored it", async () => {
    hearSyslog(1);
    // Had the batch been sent again, it would have been stored a second time.
    simulation.answer({ kind: "timeout" }, { kind: "stored" });

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(1);
    expect(simulation.waitsInMs).toEqual([]);
    expect(loggedErrors()).toHaveLength(1);
    expect(loggedErrors()[0]).toContain(
      "Syslog receiver failed to forward a batch of 1 message(s): ",
    );
    expect(loggedErrors()[0]).toContain("timeout of 30000ms exceeded");
    expect(syslog.buffer).toHaveLength(0);
  });

  test("not even after a failure that came back fast: the attempt that timed out is the last", async () => {
    hearSyslog(1);
    simulation.answer(
      { kind: "error", statusCode: 503 },
      { kind: "timeout" },
      { kind: "stored" },
    );

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(2);
    expect(simulation.waitsInMs).toEqual([1500]);
    expect(loggedErrors()).toHaveLength(1);
    expect(loggedErrors()[0]).toContain("timeout of 30000ms exceeded");
  });

  test("a failure that is slow to come back is not sent again either", async () => {
    hearSyslog(1);
    simulation.answer(
      { kind: "error", statusCode: 503, tookMs: 29000 },
      { kind: "stored" },
    );

    await syslog.flush();

    // 29 seconds, then a wait: the next attempt would start past 30.
    expect(simulation.attempts).toHaveLength(1);
    expect(loggedErrors()).toEqual([
      "Syslog receiver failed to forward a batch of 1 message(s): OneUptime answered HTTP 503.",
    ]);
  });

  test("no attempt starts once the forward's 30 seconds are spent", async () => {
    hearSyslog(1);
    simulation.answer({ kind: "error", statusCode: 503, tookMs: 14000 });

    await syslog.flush();

    /*
     * 14s, a 1.5s wait, 14s: after the next wait (3s) the third attempt
     * would start past 30 seconds, so it is not started.
     */
    expect(simulation.attempts).toHaveLength(2);
    expect(simulation.attempts[1]!.startedAfterMs).toBe(15500);
    expect(loggedErrors()).toEqual([
      "Syslog receiver failed to forward a batch of 1 message(s): OneUptime answered HTTP 503.",
    ]);
  });

  test("a refusal that sending again cannot change (a 4xx) is not sent again", async () => {
    hearSyslog(1);
    simulation.answer({
      kind: "error",
      statusCode: 400,
      message: "Invalid syslog batch",
    });

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(1);
    expect(loggedErrors()).toEqual([
      "Syslog receiver failed to forward a batch of 1 message(s): OneUptime answered HTTP 400 - Invalid syslog batch.",
    ]);
  });

  test("the flush goes on to the next batch after a lost one, and that batch gets tries of its own", async () => {
    hearSyslog(150);
    simulation.answer(
      { kind: "error", statusCode: 503 },
      { kind: "error", statusCode: 503 },
      { kind: "error", statusCode: 503 },
      { kind: "stored" },
    );

    await syslog.flush();

    expect(simulation.attempts).toHaveLength(4);
    expect(
      [0, 1, 2, 3].map((index: number): number => {
        return sentSyslogMessages(index);
      }),
    ).toEqual([100, 100, 100, 50]);
    expect(loggedErrors()).toEqual([
      "Syslog receiver failed to forward a batch of 100 message(s): OneUptime answered HTTP 503.",
    ]);
    expect(syslog.buffer).toHaveLength(0);
    expect(syslog.isFlushing).toBe(false);
  });
});

describe("the flow collector's forward", () => {
  test("a batch OneUptime answers 503 to is sent twice more, then logged and dropped", async () => {
    hearFlows(2);
    simulation.answer({
      kind: "error",
      statusCode: 503,
      message: "The flow queue is not available",
    });

    await flows.flush();

    expect(simulation.attempts).toHaveLength(3);
    expect(simulation.attempts[0]!.url).toBe(
      "https://oneuptime.example.com/probe-ingest/probe/network-flow",
    );
    expect(simulation.attempts[0]!.timeoutInMs).toBe(30000);
    expect(simulation.waitsInMs).toEqual([1500, 3000]);
    expect(loggedErrors()).toEqual([
      "Flow collector failed to forward a batch of 2 flow record(s): OneUptime answered HTTP 503 - The flow queue is not available.",
    ]);
    expect(flows.aggregator.size).toBe(0);
    expect(flows.isFlushing).toBe(false);
  });

  test("a batch stored on a later try is not logged as lost", async () => {
    hearFlows(1);
    simulation.answer({ kind: "error", statusCode: 503 }, { kind: "stored" });

    await flows.flush();

    expect(simulation.attempts).toHaveLength(2);
    expect(loggedErrors()).toEqual([]);
  });

  test("OneUptime refusing connections while it restarts is ridden out when it is back in time", async () => {
    hearFlows(1);
    simulation.answer({ kind: "refused" }, { kind: "stored" });

    await flows.flush();

    expect(simulation.attempts).toHaveLength(2);
    expect(loggedErrors()).toEqual([]);
  });

  test("an attempt that timed out is never sent again: its conversations would be counted twice", async () => {
    hearFlows(1);
    simulation.answer({ kind: "timeout" }, { kind: "stored" });

    await flows.flush();

    expect(simulation.attempts).toHaveLength(1);
    expect(loggedErrors()).toHaveLength(1);
    expect(loggedErrors()[0]).toContain(
      "Flow collector failed to forward a batch of 1 flow record(s): ",
    );
    expect(loggedErrors()[0]).toContain("timeout of 30000ms exceeded");
    expect(flows.aggregator.size).toBe(0);
  });
});

describe("the trap receiver's forward", () => {
  test("a trap OneUptime answers 503 to is sent twice more, then fails with what OneUptime said", async () => {
    simulation.answer({
      kind: "error",
      statusCode: 503,
      message: "The trap queue is not available",
    });

    // Thrown to the listener that heard the trap, which logs it (forward()).
    await expect(traps.forwardToOneUptime(linkDownTrap())).rejects.toThrow(
      `OneUptime did not record the trap ${LINK_DOWN_OID} from ${SOURCE_IP}: it answered HTTP 503 (The trap queue is not available).`,
    );

    expect(simulation.attempts).toHaveLength(3);
    expect(simulation.attempts[0]!.url).toMatch(/\/probe\/snmp-trap$/);
    expect(simulation.attempts[0]!.timeoutInMs).toBe(30000);
    expect(simulation.waitsInMs).toEqual([1500, 3000]);
  });

  test("a trap stored on a later try is recorded, not reported lost", async () => {
    simulation.answer({ kind: "error", statusCode: 503 }, { kind: "stored" });

    await expect(
      traps.forwardToOneUptime(linkDownTrap()),
    ).resolves.toBeUndefined();

    expect(simulation.attempts).toHaveLength(2);
  });

  test("OneUptime refusing connections while it restarts is ridden out when it is back in time", async () => {
    simulation.answer(
      { kind: "refused" },
      { kind: "refused" },
      { kind: "stored" },
    );

    await expect(
      traps.forwardToOneUptime(linkDownTrap()),
    ).resolves.toBeUndefined();

    expect(simulation.attempts).toHaveLength(3);
  });

  test("an attempt that timed out is never sent again, and the forward fails as it always has", async () => {
    simulation.answer({ kind: "timeout" }, { kind: "stored" });

    await expect(traps.forwardToOneUptime(linkDownTrap())).rejects.toThrow(
      "timeout of 30000ms exceeded",
    );

    expect(simulation.attempts).toHaveLength(1);
  });

  test("a trap OneUptime refuses as malformed is not sent again - resending cannot change it - and fails", async () => {
    simulation.answer({
      kind: "error",
      statusCode: 400,
      message: "The trap could not be read.",
    });

    await expect(traps.forwardToOneUptime(linkDownTrap())).rejects.toThrow(
      "it answered HTTP 400",
    );

    expect(simulation.attempts).toHaveLength(1);
  });
});
