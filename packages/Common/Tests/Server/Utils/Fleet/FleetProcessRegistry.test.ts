import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  FLEET_PROCESSES_KEY,
  FLEET_PROCESS_WRITE_TIMEOUT_MS,
  FleetProcessClient,
  FleetProcessRegistry,
  fleetProcessField,
} from "../../../../Server/Utils/Fleet/FleetProcessRegistry";
import GracefulShutdown, {
  ShutdownPriority,
} from "../../../../Server/Utils/GracefulShutdown";
import logger from "../../../../Server/Utils/Logger";
import {
  FLEET_PROCESS_FORGET_AFTER_MS,
  FLEET_PROCESS_REPORT_EVERY_MS,
  FLEET_PROCESS_STALE_AFTER_MS,
  FleetProcess,
  FleetProcessSource,
  FleetProcessesAnswer,
} from "../../../../Types/Fleet/FleetProcess";
import { FleetRole } from "../../../../Types/Fleet/FleetRole";

/*
 * EVERY RUNNING ONEUPTIME PROCESS, KEPT IN ONE VALKEY HASH (#12796),
 * against a Valkey of the test's own.
 *
 * Each process of the App image says every minute that it runs, with its
 * role, its pod's name and its release, and takes itself out on its way
 * out; a global probe's check-in and the global Runner's heartbeat say it
 * for them. A reader lists every process that runs, those that stopped
 * reporting in the last day, and forgets the rest. When Valkey cannot be
 * reached nothing waits for it, and a reader lists the process that
 * answered, saying why.
 */

const NOW_MS: number = Date.parse("2026-12-04T12:00:00.000Z");
const APP_POD: string = "oneuptime-app-6f7-q2";
const WORKER_POD: string = "oneuptime-worker-7d9f8-abcde";

class FakeValkey implements FleetProcessClient {
  public hash: Map<string, string> = new Map<string, string>();
  public expiries: Map<string, number> = new Map<string, number>();
  public forgotten: Array<string> = [];
  public reads: number = 0;
  public failing: boolean = false;
  public hangs: boolean = false;

  public async hset(
    key: string,
    field: string,
    value: string,
  ): Promise<number> {
    await this.answer();
    expect(key).toBe(FLEET_PROCESSES_KEY);
    this.hash.set(field, value);
    return 1;
  }

  public async hgetall(key: string): Promise<Record<string, string>> {
    await this.answer();
    expect(key).toBe(FLEET_PROCESSES_KEY);
    this.reads++;
    return Object.fromEntries(this.hash.entries());
  }

  public async hdel(key: string, ...fields: Array<string>): Promise<number> {
    await this.answer();
    expect(key).toBe(FLEET_PROCESSES_KEY);

    for (const field of fields) {
      this.forgotten.push(field);
      this.hash.delete(field);
    }

    return fields.length;
  }

  public async expire(key: string, seconds: number): Promise<number> {
    await this.answer();
    this.expiries.set(key, seconds);
    return 1;
  }

  // What is kept of `role` on `hostname`.
  public processOf(role: FleetRole, hostname: string): FleetProcess | null {
    const value: string | undefined = this.hash.get(
      fleetProcessField(role, hostname),
    );

    return value ? (JSON.parse(value) as FleetProcess) : null;
  }

  // Write a process as another replica would have.
  public put(fleetProcess: FleetProcess): void {
    this.hash.set(
      fleetProcessField(fleetProcess.role, fleetProcess.hostname),
      JSON.stringify(fleetProcess),
    );
  }

  private answer(): Promise<void> {
    if (this.failing) {
      return Promise.reject(new Error("connect ECONNREFUSED 10.0.0.7:6379"));
    }

    if (this.hangs) {
      return new Promise<void>((): void => {
        // Never answers.
      });
    }

    return Promise.resolve();
  }
}

let nowMs: number = NOW_MS;
let started: Array<FleetProcessRegistry> = [];

const now: () => number = (): number => {
  return nowMs;
};

const seenAgo: (ms: number) => string = (ms: number): string => {
  return new Date(nowMs - ms).toISOString();
};

const registryOn: (valkey: FakeValkey | null) => FleetProcessRegistry = (
  valkey: FakeValkey | null,
): FleetProcessRegistry => {
  const registry: FleetProcessRegistry = new FleetProcessRegistry(
    (): FleetProcessClient | null => {
      return valkey;
    },
    now,
  );

  started.push(registry);

  return registry;
};

// Let every write the registry started without waiting run to its end.
const settle: () => Promise<void> = async (): Promise<void> => {
  for (let i: number = 0; i < 50; i++) {
    await Promise.resolve();
  }
};

const hostnamesOf: (processes: Array<FleetProcess>) => Array<string> = (
  processes: Array<FleetProcess>,
): Array<string> => {
  return processes.map((p: FleetProcess): string => {
    return `${p.role}/${p.hostname}`;
  });
};

beforeEach((): void => {
  nowMs = NOW_MS;
  started = [];
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
  jest
    .spyOn(GracefulShutdown, "registerHandler")
    .mockImplementation((): void => {});
});

afterEach(async (): Promise<void> => {
  for (const registry of started) {
    await registry.stop();
  }

  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("a process of the App image says it runs", () => {
  test("at once and every minute, under its role and its pod's name, with its release; and takes itself out on its way out", async () => {
    jest.useFakeTimers();

    const valkey: FakeValkey = new FakeValkey();
    const registry: FleetProcessRegistry = registryOn(valkey);

    registry.start({
      role: FleetRole.Worker,
      hostname: WORKER_POD,
      version: "10.0.1",
      gitSha: "a1b2c3d",
    });
    await settle();

    expect(GracefulShutdown.registerHandler).toHaveBeenCalledWith(
      "fleet-process-registry",
      ShutdownPriority.Buffers,
      expect.any(Function),
    );
    expect(valkey.processOf(FleetRole.Worker, WORKER_POD)).toEqual({
      role: "worker",
      hostname: WORKER_POD,
      version: "10.0.1",
      gitSha: "a1b2c3d",
      startedAt: expect.any(String),
      lastSeenAt: "2026-12-04T12:00:00.000Z",
    });
    // It started before it said so.
    expect(
      Date.parse(valkey.processOf(FleetRole.Worker, WORKER_POD)!.startedAt!),
    ).toBeLessThanOrEqual(NOW_MS);
    // The hash outlives the day a process is remembered.
    expect(valkey.expiries.get(FLEET_PROCESSES_KEY)! * 1000).toBeGreaterThan(
      FLEET_PROCESS_FORGET_AFTER_MS,
    );

    nowMs += FLEET_PROCESS_REPORT_EVERY_MS;
    jest.advanceTimersByTime(FLEET_PROCESS_REPORT_EVERY_MS);
    await settle();

    expect(valkey.processOf(FleetRole.Worker, WORKER_POD)!.lastSeenAt).toBe(
      "2026-12-04T12:01:00.000Z",
    );

    await registry.stop();

    expect(valkey.processOf(FleetRole.Worker, WORKER_POD)).toBeNull();
    expect(valkey.forgotten).toEqual([
      fleetProcessField(FleetRole.Worker, WORKER_POD),
    ]);
  });

  test("once an hour it takes out what no one has seen for a day", async () => {
    jest.useFakeTimers();

    const valkey: FakeValkey = new FakeValkey();
    const registry: FleetProcessRegistry = registryOn(valkey);

    registry.start({ role: FleetRole.App, hostname: APP_POD, version: "1" });
    await settle();

    valkey.put({
      role: FleetRole.Worker,
      hostname: "worker-gone",
      version: "1",
      gitSha: null,
      startedAt: null,
      lastSeenAt: seenAgo(FLEET_PROCESS_FORGET_AFTER_MS - 10 * 60 * 1000),
    });

    // It said so at start, and 58 times since.
    for (let minute: number = 0; minute < 58; minute++) {
      nowMs += FLEET_PROCESS_REPORT_EVERY_MS;
      jest.advanceTimersByTime(FLEET_PROCESS_REPORT_EVERY_MS);
      await settle();
    }

    // The hour is not up yet: nothing read, nothing taken out.
    expect(valkey.reads).toBe(0);
    expect(valkey.processOf(FleetRole.Worker, "worker-gone")).not.toBeNull();

    nowMs += FLEET_PROCESS_REPORT_EVERY_MS;
    jest.advanceTimersByTime(FLEET_PROCESS_REPORT_EVERY_MS);
    await settle();

    expect(valkey.reads).toBe(1);
    expect(valkey.processOf(FleetRole.Worker, "worker-gone")).toBeNull();
    expect(valkey.processOf(FleetRole.App, APP_POD)).not.toBeNull();
  });

  test("a Valkey that cannot be reached, or never answers, holds nothing up and throws nowhere", async () => {
    jest.useFakeTimers();

    const valkey: FakeValkey = new FakeValkey();
    valkey.failing = true;

    const registry: FleetProcessRegistry = registryOn(valkey);

    registry.start({ role: FleetRole.App, hostname: APP_POD, version: "1" });
    await settle();

    expect(logger.debug).toHaveBeenCalledWith(
      expect.stringContaining("ECONNREFUSED"),
    );

    valkey.failing = false;
    valkey.hangs = true;

    const recording: Promise<void> = registry.record({
      role: FleetRole.Probe,
      hostname: "probe-0",
    });

    jest.advanceTimersByTime(FLEET_PROCESS_WRITE_TIMEOUT_MS);
    await expect(recording).resolves.toBeUndefined();
    expect(logger.debug).toHaveBeenCalledWith(
      expect.stringContaining(
        `Valkey did not answer within ${FLEET_PROCESS_WRITE_TIMEOUT_MS}\u00A0ms.`,
      ),
    );

    const stopping: Promise<void> = registry.stop();

    jest.advanceTimersByTime(FLEET_PROCESS_WRITE_TIMEOUT_MS);
    await expect(stopping).resolves.toBeUndefined();

    valkey.hangs = false;
  });
});

describe("a check-in says a global probe or the global Runner runs", () => {
  test("under its role and its hostname, its release and when it started as it says", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const registry: FleetProcessRegistry = registryOn(valkey);

    await registry.record({
      role: FleetRole.Probe,
      hostname: "  oneuptime-probe-1-6c9d  ",
      version: "10.0.1",
      startedAt: "2026-12-04T09:00:00.000Z",
    });
    await registry.record({
      role: FleetRole.Runner,
      hostname: "oneuptime-runner-0",
      version: "10.0.0",
    });

    expect(valkey.processOf(FleetRole.Probe, "oneuptime-probe-1-6c9d")).toEqual(
      {
        role: "probe",
        hostname: "oneuptime-probe-1-6c9d",
        version: "10.0.1",
        gitSha: null,
        startedAt: "2026-12-04T09:00:00.000Z",
        lastSeenAt: "2026-12-04T12:00:00.000Z",
      },
    );
    expect(
      valkey.processOf(FleetRole.Runner, "oneuptime-runner-0"),
    ).toMatchObject({ version: "10.0.0", startedAt: null });
  });

  test("a release or a commit said as unknown - what one unset says - is none", async () => {
    const valkey: FakeValkey = new FakeValkey();

    await registryOn(valkey).record({
      role: FleetRole.App,
      hostname: APP_POD,
      version: "unknown",
      gitSha: "UNKNOWN",
    });

    expect(valkey.processOf(FleetRole.App, APP_POD)).toMatchObject({
      version: null,
      gitSha: null,
    });
  });

  test("one that names no host is not kept", async () => {
    const valkey: FakeValkey = new FakeValkey();

    await registryOn(valkey).record({ role: FleetRole.Runner, hostname: "  " });

    expect(valkey.hash.size).toBe(0);
  });
});

describe("reading every running process", () => {
  test("lists every process that runs, this one taken live, and those that stopped reporting in the last day; forgets the rest", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const registry: FleetProcessRegistry = registryOn(valkey);

    registry.start({
      role: FleetRole.App,
      hostname: APP_POD,
      version: "10.0.1",
      gitSha: "a1b2c3d",
    });
    await settle();

    valkey.put({
      role: FleetRole.Worker,
      hostname: WORKER_POD,
      version: "10.0.1",
      gitSha: "a1b2c3d",
      startedAt: null,
      lastSeenAt: seenAgo(30_000),
    });
    valkey.put({
      role: FleetRole.TelemetryWriter,
      hostname: "oneuptime-telemetry-writer-0",
      version: "9.9.0",
      gitSha: null,
      startedAt: null,
      lastSeenAt: seenAgo(FLEET_PROCESS_STALE_AFTER_MS + 60_000),
    });
    valkey.put({
      role: FleetRole.Ingest,
      hostname: "ingest-last-week",
      version: "9.0.0",
      gitSha: null,
      startedAt: null,
      lastSeenAt: seenAgo(7 * FLEET_PROCESS_FORGET_AFTER_MS),
    });
    valkey.hash.set("not a field", "not a process");
    valkey.hash.set(
      fleetProcessField(FleetRole.Worker, "someone-else"),
      JSON.stringify({
        role: "worker",
        hostname: "a-third-name",
        lastSeenAt: seenAgo(1000),
      }),
    );

    // This process wrote a minute ago; it is listed as seen now.
    nowMs += 60_000;

    const answer: FleetProcessesAnswer = await registry.read();

    expect(answer.source).toBe(FleetProcessSource.Fleet);
    expect(answer.unavailableReason).toBeNull();
    expect(hostnamesOf(answer.processes)).toEqual([
      `app/${APP_POD}`,
      `worker/${WORKER_POD}`,
    ]);
    expect(answer.processes[0]!.lastSeenAt).toBe("2026-12-04T12:01:00.000Z");
    expect(hostnamesOf(answer.stoppedReporting)).toEqual([
      "telemetry-writer/oneuptime-telemetry-writer-0",
    ]);
    // The one left behind has stopped: what runs runs one release.
    expect(answer.versions).toEqual([{ version: "10.0.1", processes: 2 }]);
    expect(answer.isMixedVersions).toBe(false);
    expect(valkey.forgotten.sort()).toEqual(
      [
        fleetProcessField(FleetRole.Ingest, "ingest-last-week"),
        fleetProcessField(FleetRole.Worker, "someone-else"),
        "not a field",
      ].sort(),
    );
  });

  test("says when the running processes run more than one release", async () => {
    const valkey: FakeValkey = new FakeValkey();
    const registry: FleetProcessRegistry = registryOn(valkey);

    registry.start({
      role: FleetRole.App,
      hostname: APP_POD,
      version: "10.0.1",
    });
    await settle();

    valkey.put({
      role: FleetRole.Worker,
      hostname: "worker-an-upgrade-left-behind",
      version: "9.9.0",
      gitSha: null,
      startedAt: null,
      lastSeenAt: seenAgo(20_000),
    });

    const answer: FleetProcessesAnswer = await registry.read();

    expect(answer.isMixedVersions).toBe(true);
    expect(answer.versions).toEqual([
      { version: "10.0.1", processes: 1 },
      { version: "9.9.0", processes: 1 },
    ]);
  });

  test("with Valkey not connected, unreadable or its client throwing, lists this process alone and says why", async () => {
    const own: { role: FleetRole; hostname: string; version: string } = {
      role: FleetRole.App,
      hostname: APP_POD,
      version: "10.0.1",
    };

    const disconnected: FleetProcessRegistry = registryOn(null);
    disconnected.start(own);

    expect(await disconnected.read()).toMatchObject({
      source: FleetProcessSource.ThisProcess,
      unavailableReason: "Valkey is not connected.",
      processes: [{ role: "app", hostname: APP_POD, version: "10.0.1" }],
    });

    const valkey: FakeValkey = new FakeValkey();
    const unreadable: FleetProcessRegistry = registryOn(valkey);
    unreadable.start(own);
    await settle();
    valkey.failing = true;

    const answer: FleetProcessesAnswer = await unreadable.read();

    expect(answer.source).toBe(FleetProcessSource.ThisProcess);
    expect(answer.unavailableReason).toContain(
      "Valkey could not be read (connect ECONNREFUSED 10.0.0.7:6379)",
    );
    expect(hostnamesOf(answer.processes)).toEqual([`app/${APP_POD}`]);

    const throwing: FleetProcessRegistry = new FleetProcessRegistry(
      (): FleetProcessClient | null => {
        throw new Error("Valkey client not built");
      },
      now,
    );
    started.push(throwing);

    expect(await throwing.read()).toMatchObject({
      source: FleetProcessSource.ThisProcess,
      unavailableReason: "Valkey is not connected.",
      processes: [],
    });
  });
});
