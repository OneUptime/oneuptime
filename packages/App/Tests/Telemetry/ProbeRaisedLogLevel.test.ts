import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ProbeRaisedLogLevel from "../../FeatureSet/Telemetry/Utils/ProbeRaisedLogLevel";
import Probe from "Common/Models/DatabaseModels/Probe";
import ProbeService from "Common/Server/Services/ProbeService";
import logger from "Common/Server/Utils/Logger";
import GlobalProbeReader from "Common/Server/Utils/Probe/GlobalProbeReader";
import RaisedLogLevelStore from "Common/Server/Utils/RaisedLogLevelStore";
import {
  RAISED_LOG_LEVEL_ANSWER_FIELD,
  RaisedLogLevel,
  RaisedLogLevelService,
} from "Common/Types/AdminDashboard/RaisedLogLevel";
import ObjectID from "Common/Types/ObjectID";
import type { SpyInstance } from "jest-mock";

/*
 * WHAT A PROBE'S /alive IS TOLD OF THE GLOBAL PROBES' RAISED LOG LEVEL
 * (#12835): a global probe is told, a project's own probe never is - its
 * project runs it on its own machines. Whether a probe is global is read
 * from Postgres only while a raise holds, once for each probe, and a read
 * that fails never fails the probe's /alive.
 */

const RAISE: RaisedLogLevel = {
  service: RaisedLogLevelService.Probe,
  level: "DEBUG",
  raisedAt: new Date(Date.now()).toISOString(),
  until: new Date(Date.now() + 15 * 60 * 1000).toISOString(),
  raisedByUserId: "admin-1",
};

let raise: RaisedLogLevel | null;
let isGlobalProbe: boolean;
let findOneById: SpyInstance<typeof ProbeService.findOneById>;

const probeWith: (isGlobal: boolean) => Probe = (isGlobal: boolean): Probe => {
  const probe: Probe = new Probe();
  probe.isGlobalProbe = isGlobal;
  return probe;
};

beforeEach(() => {
  GlobalProbeReader.forget();
  raise = RAISE;
  isGlobalProbe = true;

  jest
    .spyOn(RaisedLogLevelStore, "getRaise")
    .mockImplementation(
      (service: RaisedLogLevelService): RaisedLogLevel | null => {
        return service === RaisedLogLevelService.Probe ? raise : null;
      },
    );

  findOneById = jest
    .spyOn(ProbeService, "findOneById")
    .mockImplementation((async (): Promise<Probe> => {
      return probeWith(isGlobalProbe);
    }) as never);

  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ProbeRaisedLogLevel.answerFor", () => {
  test("tells a global probe the raise, without who raised it", async () => {
    await expect(
      ProbeRaisedLogLevel.answerFor(ObjectID.generate()),
    ).resolves.toEqual({
      [RAISED_LOG_LEVEL_ANSWER_FIELD]: { ...RAISE, raisedByUserId: null },
    });
  });

  test("tells a project's own probe nothing", async () => {
    isGlobalProbe = false;

    await expect(
      ProbeRaisedLogLevel.answerFor(ObjectID.generate()),
    ).resolves.toEqual({});
  });

  test("reads whether a probe is global once, not at every check-in", async () => {
    const probeId: ObjectID = ObjectID.generate();

    await ProbeRaisedLogLevel.answerFor(probeId);
    await ProbeRaisedLogLevel.answerFor(probeId);
    await ProbeRaisedLogLevel.answerFor(probeId);

    expect(findOneById).toHaveBeenCalledTimes(1);
  });

  test("with nothing raised, tells nothing and reads nothing", async () => {
    raise = null;

    await expect(
      ProbeRaisedLogLevel.answerFor(ObjectID.generate()),
    ).resolves.toEqual({});
    expect(findOneById).not.toHaveBeenCalled();
  });

  test("a read that fails tells nothing, and never fails the check-in", async () => {
    findOneById.mockImplementation((async (): Promise<Probe> => {
      throw new Error("Postgres is away");
    }) as never);

    await expect(
      ProbeRaisedLogLevel.answerFor(ObjectID.generate()),
    ).resolves.toEqual({});
  });
});
