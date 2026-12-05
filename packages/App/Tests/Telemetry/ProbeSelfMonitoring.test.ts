import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ProbeRaisedLogLevel from "../../FeatureSet/Telemetry/Utils/ProbeRaisedLogLevel";
import ProbeSelfMonitoring from "../../FeatureSet/Telemetry/Utils/ProbeSelfMonitoring";
import Probe from "Common/Models/DatabaseModels/Probe";
import ProbeService from "Common/Server/Services/ProbeService";
import logger from "Common/Server/Utils/Logger";
import SelfMonitoringWatcher from "Common/Server/Utils/SelfMonitoring/SelfMonitoringWatcher";
import ObjectID from "Common/Types/ObjectID";
import { toSelfMonitoringProbeAnswer } from "Common/Types/SelfMonitoring/SelfMonitoring";
import type { SpyInstance } from "jest-mock";

/*
 * WHAT A PROBE'S /alive IS TOLD OF MONITOR THIS ONEUPTIME (#12833): while it
 * is on, a global probe is told the key to send its own telemetry with; a
 * project's own probe never is - the key writes to OneUptime's own project.
 * While it is off, /alive reads nothing. A read that fails tells nothing,
 * and never fails the probe's /alive.
 */

let ingestionKey: string | null;
let isGlobalProbe: boolean;
let findOneById: SpyInstance<typeof ProbeService.findOneById>;

beforeEach(() => {
  ProbeRaisedLogLevel.forget();
  ingestionKey = "the-key";
  isGlobalProbe = true;

  jest
    .spyOn(SelfMonitoringWatcher, "getIngestionKey")
    .mockImplementation((): string | null => {
      return ingestionKey;
    });

  findOneById = jest
    .spyOn(ProbeService, "findOneById")
    .mockImplementation((async (): Promise<Probe> => {
      const probe: Probe = new Probe();
      probe.isGlobalProbe = isGlobalProbe;
      return probe;
    }) as never);

  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ProbeSelfMonitoring.answerFor", () => {
  test("tells a global probe the key, while it is on", async () => {
    await expect(
      ProbeSelfMonitoring.answerFor(ObjectID.generate()),
    ).resolves.toEqual(toSelfMonitoringProbeAnswer("the-key"));
  });

  test("tells a project's own probe nothing", async () => {
    isGlobalProbe = false;

    await expect(
      ProbeSelfMonitoring.answerFor(ObjectID.generate()),
    ).resolves.toEqual({});
  });

  test("while it is off, tells nothing and reads nothing", async () => {
    ingestionKey = null;

    await expect(
      ProbeSelfMonitoring.answerFor(ObjectID.generate()),
    ).resolves.toEqual({});
    expect(findOneById).not.toHaveBeenCalled();
  });

  test("reads whether a probe is global once, with the raised log level's read", async () => {
    const probeId: ObjectID = ObjectID.generate();

    await ProbeSelfMonitoring.answerFor(probeId);
    await ProbeSelfMonitoring.answerFor(probeId);
    await ProbeRaisedLogLevel.isGlobalProbe(probeId);

    expect(findOneById).toHaveBeenCalledTimes(1);
  });

  test("a read that fails tells nothing, and never fails the check-in", async () => {
    findOneById.mockImplementation((async (): Promise<Probe> => {
      throw new Error("Postgres is away");
    }) as never);

    await expect(
      ProbeSelfMonitoring.answerFor(ObjectID.generate()),
    ).resolves.toEqual({});
  });
});
