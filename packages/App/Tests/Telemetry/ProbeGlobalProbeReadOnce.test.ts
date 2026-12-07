import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ProbeCheckInLogLines from "../../FeatureSet/Telemetry/Utils/ProbeCheckInLogLines";
import ProbeCheckInProcess from "../../FeatureSet/Telemetry/Utils/ProbeCheckInProcess";
import ProbeRaisedLogLevel from "../../FeatureSet/Telemetry/Utils/ProbeRaisedLogLevel";
import ProbeSelfMonitoring from "../../FeatureSet/Telemetry/Utils/ProbeSelfMonitoring";
import Probe from "Common/Models/DatabaseModels/Probe";
import ProbeService from "Common/Server/Services/ProbeService";
import FleetLogStream from "Common/Server/Utils/Fleet/FleetLogStream";
import FleetProcessRegistry from "Common/Server/Utils/Fleet/FleetProcessRegistry";
import logger from "Common/Server/Utils/Logger";
import GlobalProbeReader from "Common/Server/Utils/Probe/GlobalProbeReader";
import RaisedLogLevelStore from "Common/Server/Utils/RaisedLogLevelStore";
import SelfMonitoringWatcher from "Common/Server/Utils/SelfMonitoring/SelfMonitoringWatcher";
import {
  RaisedLogLevel,
  RaisedLogLevelService,
} from "Common/Types/AdminDashboard/RaisedLogLevel";
import { CHECK_IN_LOG_LINES_FIELD } from "Common/Types/Fleet/FleetLog";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { PROBE_REPLICA_DIAGNOSTICS_FIELD } from "Common/Types/Probe/ProbeReplicaDiagnostics";
import type { SpyInstance } from "jest-mock";

/*
 * WHAT A PROBE'S /alive DOES THAT TURNS ON WHETHER IT IS A GLOBAL PROBE:
 * what it is told of the raised log level (#12835) and of Monitor this
 * OneUptime (#12833), whether the log lines it carries are kept (#12827),
 * and whether it is listed as a running process (#12796). All four ask
 * GlobalProbeReader, so once one has read it for a probe, the others ask
 * Postgres nothing.
 */

const RAISE: RaisedLogLevel = {
  service: RaisedLogLevelService.Probe,
  level: "DEBUG",
  raisedAt: new Date(Date.now()).toISOString(),
  until: new Date(Date.now() + 15 * 60 * 1000).toISOString(),
  raisedByUserId: "admin-1",
};

// What a probe's /alive carries of itself.
const ALIVE_BODY: JSONObject = {
  [CHECK_IN_LOG_LINES_FIELD]: {
    hostname: "oneuptime-probe-1-6c9d",
    lines: [
      {
        time: "2026-12-04T11:59:00.000Z",
        level: "ERROR",
        reference: null,
        message: "Could not reach the ingest endpoint",
        stack: null,
      },
    ],
  },
  [PROBE_REPLICA_DIAGNOSTICS_FIELD]: {
    instanceId: "probe-instance-1",
    hostname: "oneuptime-probe-1-6c9d",
    reportedVersion: "10.0.1",
    reportedAt: "2026-12-04T12:00:00.000Z",
    uptimeSeconds: 3600,
  },
};

let isGlobalProbe: boolean;
let findOneById: SpyInstance<typeof ProbeService.findOneById>;
let keepSentLines: SpyInstance<typeof FleetLogStream.keepSentLines>;
let record: SpyInstance<typeof FleetProcessRegistry.record>;

// Let what was scheduled and not awaited run.
const settle: () => Promise<void> = async (): Promise<void> => {
  await new Promise<void>((resolve: () => void): void => {
    setImmediate(resolve);
  });
};

// Asks each of the four about one probe, in turn.
const checkIn: (probeId: ObjectID) => Promise<Array<JSONObject>> = async (
  probeId: ObjectID,
): Promise<Array<JSONObject>> => {
  const answers: Array<JSONObject> = [
    await ProbeRaisedLogLevel.answerFor(probeId),
    await ProbeSelfMonitoring.answerFor(probeId),
  ];

  ProbeCheckInLogLines.keep(probeId, ALIVE_BODY);
  await settle();
  ProbeCheckInProcess.record(probeId, ALIVE_BODY);
  await settle();

  return answers;
};

beforeEach(() => {
  GlobalProbeReader.forget();
  isGlobalProbe = true;

  jest
    .spyOn(RaisedLogLevelStore, "getRaise")
    .mockImplementation(
      (service: RaisedLogLevelService): RaisedLogLevel | null => {
        return service === RaisedLogLevelService.Probe ? RAISE : null;
      },
    );
  jest
    .spyOn(SelfMonitoringWatcher, "getIngestionKey")
    .mockReturnValue("the-key");
  findOneById = jest
    .spyOn(ProbeService, "findOneById")
    .mockImplementation((async (): Promise<Probe> => {
      const probe: Probe = new Probe();
      probe.isGlobalProbe = isGlobalProbe;
      return probe;
    }) as never);
  keepSentLines = jest
    .spyOn(FleetLogStream, "keepSentLines")
    .mockImplementation((): void => {
      return undefined;
    });
  record = jest
    .spyOn(FleetProcessRegistry, "record")
    .mockResolvedValue(undefined);
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  GlobalProbeReader.forget();
  jest.restoreAllMocks();
});

describe("whether a probe is a global probe, as its /alive asks it", () => {
  test("is read once for a global probe, and serves all four", async () => {
    const probeId: ObjectID = ObjectID.generate();

    const answers: Array<JSONObject> = await checkIn(probeId);
    await checkIn(probeId);

    expect(findOneById).toHaveBeenCalledTimes(1);
    expect(answers[0]).not.toEqual({});
    expect(answers[1]).not.toEqual({});
    expect(keepSentLines).toHaveBeenCalledTimes(2);
    expect(record).toHaveBeenCalledTimes(2);
  });

  test("is read once for a project's own probe, and all four leave it out", async () => {
    isGlobalProbe = false;
    const probeId: ObjectID = ObjectID.generate();

    const answers: Array<JSONObject> = await checkIn(probeId);
    await checkIn(probeId);

    expect(findOneById).toHaveBeenCalledTimes(1);
    expect(answers).toEqual([{}, {}]);
    expect(keepSentLines).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
  });
});
