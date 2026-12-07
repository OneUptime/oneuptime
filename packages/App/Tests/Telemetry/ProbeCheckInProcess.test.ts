import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ProbeCheckInProcess, {
  probeStartedAt,
} from "../../FeatureSet/Telemetry/Utils/ProbeCheckInProcess";
import ProbeRaisedLogLevel from "../../FeatureSet/Telemetry/Utils/ProbeRaisedLogLevel";
import FleetProcessRegistry from "Common/Server/Utils/Fleet/FleetProcessRegistry";
import logger from "Common/Server/Utils/Logger";
import { FleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  PROBE_REPLICA_DIAGNOSTICS_FIELD,
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";
import type { SpyInstance } from "jest-mock";

/*
 * A GLOBAL PROBE THAT CHECKS IN IS A RUNNING ONEUPTIME PROCESS (#12796):
 * its /alive's diagnostics - its hostname, its release, how long it has
 * run - list it among the running processes of OneUptime Health >
 * Support Bundle and the support bundle. A project's own probe is never
 * listed, a check-in without diagnostics costs no Postgres read, and a
 * read that fails never fails the check-in.
 */

const DIAGNOSTICS: JSONObject = {
  instanceId: "probe-instance-1",
  hostname: "oneuptime-probe-1-6c9d",
  reportedVersion: "10.0.1",
  reportedAt: "2026-12-04T12:00:00.000Z",
  uptimeSeconds: 3600,
};

let isGlobalProbe: SpyInstance<typeof ProbeRaisedLogLevel.isGlobalProbe>;
let record: SpyInstance<typeof FleetProcessRegistry.record>;

// Let what was scheduled and not awaited run.
const settle: () => Promise<void> = async (): Promise<void> => {
  await new Promise<void>((resolve: () => void): void => {
    setImmediate(resolve);
  });
};

beforeEach(() => {
  isGlobalProbe = jest
    .spyOn(ProbeRaisedLogLevel, "isGlobalProbe")
    .mockResolvedValue(true);
  record = jest
    .spyOn(FleetProcessRegistry, "record")
    .mockResolvedValue(undefined);
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ProbeCheckInProcess.record", () => {
  test("lists a global probe as running, under its hostname, with its release and when it started", async () => {
    const probeId: ObjectID = ObjectID.generate();

    ProbeCheckInProcess.record(probeId, {
      [PROBE_REPLICA_DIAGNOSTICS_FIELD]: DIAGNOSTICS,
    });
    await settle();

    expect(isGlobalProbe).toHaveBeenCalledWith(probeId);
    expect(record).toHaveBeenCalledWith({
      role: FleetRole.Probe,
      hostname: "oneuptime-probe-1-6c9d",
      version: "10.0.1",
      startedAt: "2026-12-04T11:00:00.000Z",
    });
  });

  test("never lists a project's own probe", async () => {
    isGlobalProbe.mockResolvedValue(false);

    ProbeCheckInProcess.record(ObjectID.generate(), {
      [PROBE_REPLICA_DIAGNOSTICS_FIELD]: DIAGNOSTICS,
    });
    await settle();

    expect(record).not.toHaveBeenCalled();
  });

  test("a check-in without diagnostics, with ones that are not, or without a probe, reads nothing", async () => {
    ProbeCheckInProcess.record(ObjectID.generate(), {});
    ProbeCheckInProcess.record(ObjectID.generate(), undefined);
    ProbeCheckInProcess.record(ObjectID.generate(), {
      [PROBE_REPLICA_DIAGNOSTICS_FIELD]: { hostname: "no instance id" },
    });
    ProbeCheckInProcess.record(null, {
      [PROBE_REPLICA_DIAGNOSTICS_FIELD]: DIAGNOSTICS,
    });
    await settle();

    expect(isGlobalProbe).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
  });

  test("a read that fails lists nothing, and never throws", async () => {
    isGlobalProbe.mockRejectedValue(new Error("Postgres is unreachable"));

    expect((): void => {
      ProbeCheckInProcess.record(ObjectID.generate(), {
        [PROBE_REPLICA_DIAGNOSTICS_FIELD]: DIAGNOSTICS,
      });
    }).not.toThrow();
    await settle();

    expect(record).not.toHaveBeenCalled();
    expect(logger.debug).toHaveBeenCalled();
  });
});

describe("probeStartedAt", () => {
  test("is when the replica said it was, less how long it had run", () => {
    const diagnostics: ProbeReplicaDiagnostics = parseProbeReplicaDiagnostics({
      ...DIAGNOSTICS,
      uptimeSeconds: 90,
    })!;

    expect(probeStartedAt(diagnostics)).toBe("2026-12-04T11:58:30.000Z");
  });
});
