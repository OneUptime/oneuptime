import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Redis as RedisClient } from "ioredis";
import CacheGenerations from "../../../../Server/Infrastructure/CacheGenerations";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import NetworkDeviceService from "../../../../Server/Services/NetworkDeviceService";
import ProbeService from "../../../../Server/Services/ProbeService";
import logger from "../../../../Server/Utils/Logger";
import SnmpTrapReceiverReports, {
  SNMP_TRAP_RECEIVER_REFUSALS_RECORDED_FOR_SECONDS,
  SNMP_TRAP_RECEIVER_REPORT_RECORDED_FOR_SECONDS,
  getRecordedReportKey,
} from "../../../../Server/Utils/Monitor/SnmpTrapReceiverReports";
import SnmpTrapReceiverUsersGeneration, {
  SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE,
} from "../../../../Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import ObjectID from "../../../../Types/ObjectID";
import SnmpAuthProtocol from "../../../../Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../../../../Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../../../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import {
  SnmpTrapReceiverReport,
  SnmpTrapReceiverUser,
  SnmpTrapRefusalReason,
} from "../../../../Types/Probe/SnmpTrapReceiver";

/*
 * A PROBE'S SNMPv3 TRAP USERS' GENERATION, AND WHAT WAS LAST WRITTEN FOR
 * ITS REPORT, against a REAL Valkey (OneUptime issue #12308).
 *
 * A probe's users are read once and kept, in the App process that read
 * them, under the generation SnmpTrapReceiverUsersGeneration gives - until
 * a write of what they are read from starts a new one. Such a write runs in
 * whichever App process took it, and the probe's asks may reach any other:
 * what matters is that the other sees it. "App processes" here are separate
 * copies of the modules, each with its own connection, as separate App
 * servers are to Valkey. And a report that says what the probe's last one
 * did is not written again (SnmpTrapReceiverReports.recordUnlessUnchanged):
 * what was written is remembered in Valkey for its time - a fingerprint,
 * never the report's users or their passphrases.
 *
 * It needs Valkey or Redis: CI's test-setup.sh starts one on localhost:6310
 * and `npm test` exports its settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16384:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16384 \
 *     npx jest Tests/Server/Utils/Monitor/SnmpTrapReceiverUsersGenerationValkey.test.ts
 *
 * Every key it writes belongs to a probe made for it, or is the one every
 * probe's generation shares, and is deleted afterwards.
 */

jest.setTimeout(60_000);

// Within this a change made in one App process is seen in every other.
const SEEN_WITHIN_MS: number = 5_000;
const POLL_EVERY_MS: number = 50;

interface AppProcess {
  generation: typeof SnmpTrapReceiverUsersGeneration;
  cacheGenerations: typeof CacheGenerations;
  client: RedisClient;
}

const probes: Array<ObjectID> = [];
const clients: Array<RedisClient> = [];
const processes: Array<AppProcess> = [];

let thisProcess: AppProcess;
let otherProcess: AppProcess;

function newProbe(): ObjectID {
  const probeId: ObjectID = ObjectID.generate();
  probes.push(probeId);
  return probeId;
}

// Another App server: its own copy of the modules and its own connection.
function startAppProcess(): AppProcess {
  let started: AppProcess | null = null;

  jest.isolateModules((): void => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    const redis: typeof Redis =
      require("../../../../Server/Infrastructure/Redis").default;
    const cacheGenerations: typeof CacheGenerations =
      require("../../../../Server/Infrastructure/CacheGenerations").default;
    const generation: typeof SnmpTrapReceiverUsersGeneration =
      require("../../../../Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration").default;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

    const client: RedisClient = new RedisClient(Redis.getRedisOptions());

    jest
      .spyOn(redis, "getClient")
      .mockReturnValue(client as unknown as ClientType);
    jest.spyOn(redis, "isConnected").mockReturnValue(true);

    started = { generation, cacheGenerations, client };
  });

  clients.push(started!.client);
  processes.push(started!);

  return started!;
}

async function wait(ms: number): Promise<void> {
  await new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, ms);
  });
}

// The probe's generation in a process, once it is no longer `from`.
async function generationAfter(
  appProcess: AppProcess,
  probeId: ObjectID,
  from: string | null,
): Promise<string | null> {
  const giveUpAt: number = Date.now() + SEEN_WITHIN_MS;
  let generation: string | null = await appProcess.generation.get(probeId);

  while (generation === from && Date.now() < giveUpAt) {
    await wait(POLL_EVERY_MS);
    generation = await appProcess.generation.get(probeId);
  }

  return generation;
}

beforeAll(async () => {
  // This process: the modules this file imported, on a connection of its own.
  const client: RedisClient = new RedisClient(Redis.getRedisOptions());
  await client.ping();
  clients.push(client);

  jest
    .spyOn(Redis, "getClient")
    .mockReturnValue(client as unknown as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  thisProcess = {
    generation: SnmpTrapReceiverUsersGeneration,
    cacheGenerations: CacheGenerations,
    client,
  };
  processes.push(thisProcess);

  otherProcess = startAppProcess();
  await otherProcess.client.ping();

  for (const level of ["debug", "info", "warn"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }
});

afterEach(() => {
  thisProcess.generation.clear();
  otherProcess.generation.clear();
});

afterAll(async () => {
  const keys: Array<string> = [
    `${SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE}-every-probe`,
  ];

  for (const probeId of probes) {
    keys.push(
      `${SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE}-probe:${probeId.toString()}`,
      getRecordedReportKey(probeId),
    );
  }

  if (clients[0]) {
    await clients[0].del(...keys);
  }

  for (const appProcess of processes) {
    appProcess.cacheGenerations.disconnectPubSub();
  }

  for (const client of clients) {
    client.disconnect();
  }

  jest.restoreAllMocks();
});

describe("a probe's generation, in two App processes", () => {
  test("reads the same in both while nothing changes, and is one to trust", async () => {
    const probeId: ObjectID = newProbe();

    const here: string | null = await thisProcess.generation.get(probeId);
    const there: string | null = await otherProcess.generation.get(probeId);

    expect(here).not.toBeNull();
    expect(there).toBe(here);
    expect(await thisProcess.generation.get(probeId)).toBe(here);
  });

  test("a write's new one for the probe counts at once where it was made, and in the other within moments", async () => {
    const probeId: ObjectID = newProbe();
    const before: string | null = await otherProcess.generation.get(probeId);
    expect(await thisProcess.generation.get(probeId)).toBe(before);

    // A device's credential written in this process.
    await thisProcess.generation.bumpProbes([probeId]);

    const here: string | null = await thisProcess.generation.get(probeId);
    expect(here).not.toBe(before);
    expect(here).not.toBeNull();

    const there: string | null = await generationAfter(
      otherProcess,
      probeId,
      before,
    );
    expect(there).not.toBe(before);
    expect(there).not.toBeNull();
  });

  test("another probe's does not move for it", async () => {
    const probeId: ObjectID = newProbe();
    const otherProbeId: ObjectID = newProbe();
    const otherBefore: string | null =
      await otherProcess.generation.get(otherProbeId);
    const before: string | null = await otherProcess.generation.get(probeId);

    await thisProcess.generation.bumpProbes([probeId]);
    await generationAfter(otherProcess, probeId, before);

    expect(await otherProcess.generation.get(otherProbeId)).toBe(otherBefore);
  });

  test("a write of a credential profile or a site's default probe moves every probe's", async () => {
    const probeId: ObjectID = newProbe();
    const otherProbeId: ObjectID = newProbe();
    const before: string | null = await otherProcess.generation.get(probeId);
    const otherBefore: string | null =
      await otherProcess.generation.get(otherProbeId);

    await thisProcess.generation.bumpEveryProbe();

    expect(await generationAfter(otherProcess, probeId, before)).not.toBe(
      before,
    );
    expect(
      await generationAfter(otherProcess, otherProbeId, otherBefore),
    ).not.toBe(otherBefore);
  });

  test("the same probe written by its ID in any case moves the same generation", async () => {
    const probeId: ObjectID = newProbe();
    const before: string | null = await otherProcess.generation.get(probeId);

    await thisProcess.generation.bumpProbes([probeId.toString().toUpperCase()]);

    expect(await generationAfter(otherProcess, probeId, before)).not.toBe(
      before,
    );
  });

  test("what Valkey keeps for it is a token: nothing of a probe's devices or users", async () => {
    const probeId: ObjectID = newProbe();
    await thisProcess.generation.bumpProbes([probeId]);

    const kept: string | null = await thisProcess.client.get(
      `${SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE}-probe:${probeId.toString()}`,
    );

    expect(kept).toMatch(/^[0-9a-z]+-[0-9a-f]{12}$/);
  });
});

describe("what was last written for a probe's report", () => {
  const PASSPHRASES: Array<string> = [
    "valkey-suite-auth-passphrase",
    "valkey-suite-priv-passphrase",
  ];

  const USERS: Array<SnmpTrapReceiverUser> = [
    {
      userName: "core-traps",
      securityLevel: SnmpSecurityLevel.AuthPriv,
      authProtocol: SnmpAuthProtocol.SHA256,
      authKey: PASSPHRASES[0]!,
      privProtocol: SnmpPrivProtocol.AES256,
      privKey: PASSPHRASES[1]!,
      addresses: ["10.20.0.5"],
    },
  ];

  const QUIET: SnmpTrapReceiverReport = {
    isEnabled: true,
    port: 162,
    engineId: "8000B98380A1B2C3D4E5F60718293A4B",
    userCount: 1,
    refusals: [],
  };

  const REFUSED: SnmpTrapReceiverReport = {
    ...QUIET,
    refusals: [
      {
        sourceAddress: "10.20.0.9",
        reason: SnmpTrapRefusalReason.UnknownUser,
        userName: "san-monitor",
        count: 2,
        firstSeenAt: "2026-12-03T09:00:00.000Z",
        lastSeenAt: "2026-12-03T09:01:00.000Z",
      },
    ],
  };

  let written: ReturnType<typeof jest.spyOn>;

  beforeAll(() => {
    // Postgres stands in: the report written, and the devices refusals came from.
    written = jest
      .spyOn(ProbeService, "recordSnmpTrapReceiverReport")
      .mockResolvedValue({ isKept: true, isGlobalProbe: false } as never);
    jest
      .spyOn(NetworkDeviceService, "findDevicesAtAddressesOnProbe")
      .mockResolvedValue([] as never);
    jest
      .spyOn(NetworkDeviceService, "findDnsNamedDevicesOnProbe")
      .mockResolvedValue([] as never);
  });

  afterEach(() => {
    written.mockClear();
  });

  async function recordUnlessUnchanged(
    probeId: ObjectID,
    report: SnmpTrapReceiverReport,
  ): Promise<boolean> {
    return SnmpTrapReceiverReports.recordUnlessUnchanged({
      probeId: probeId,
      report: report,
      users: USERS,
      usersGeneration: await thisProcess.generation.get(probeId),
    });
  }

  test("is remembered for an hour, and the same report after it is not written", async () => {
    const probeId: ObjectID = newProbe();

    await recordUnlessUnchanged(probeId, QUIET);
    await recordUnlessUnchanged(probeId, QUIET);

    expect(written).toHaveBeenCalledTimes(1);

    const ttl: number = await thisProcess.client.ttl(
      getRecordedReportKey(probeId),
    );
    expect(ttl).toBeGreaterThan(
      SNMP_TRAP_RECEIVER_REPORT_RECORDED_FOR_SECONDS - 60,
    );
    expect(ttl).toBeLessThanOrEqual(
      SNMP_TRAP_RECEIVER_REPORT_RECORDED_FOR_SECONDS,
    );
  });

  test("one with refusals for five minutes", async () => {
    const probeId: ObjectID = newProbe();

    await recordUnlessUnchanged(probeId, REFUSED);

    const ttl: number = await thisProcess.client.ttl(
      getRecordedReportKey(probeId),
    );
    expect(ttl).toBeGreaterThan(
      SNMP_TRAP_RECEIVER_REFUSALS_RECORDED_FOR_SECONDS - 60,
    );
    expect(ttl).toBeLessThanOrEqual(
      SNMP_TRAP_RECEIVER_REFUSALS_RECORDED_FOR_SECONDS,
    );
  });

  test("the same report, the probe's users written meanwhile in another App process, is written again", async () => {
    const probeId: ObjectID = newProbe();

    await recordUnlessUnchanged(probeId, QUIET);

    const before: string | null = await thisProcess.generation.get(probeId);
    await otherProcess.generation.bumpProbes([probeId]);
    await generationAfter(thisProcess, probeId, before);

    await recordUnlessUnchanged(probeId, QUIET);

    expect(written).toHaveBeenCalledTimes(2);
  });

  test("is a fingerprint and whether the probe keeps reports: never a user name, address or passphrase", async () => {
    const probeId: ObjectID = newProbe();

    await recordUnlessUnchanged(probeId, REFUSED);

    const kept: string | null = await thisProcess.client.get(
      getRecordedReportKey(probeId),
    );

    expect(kept).toMatch(/^[0-9a-f]{64}:kept$/);

    for (const secret of [
      ...PASSPHRASES,
      "core-traps",
      "san-monitor",
      "10.20.0.9",
    ]) {
      expect(kept).not.toContain(secret);
    }
  });
});
