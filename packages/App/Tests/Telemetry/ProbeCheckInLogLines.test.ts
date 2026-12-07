import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ProbeCheckInLogLines from "../../FeatureSet/Telemetry/Utils/ProbeCheckInLogLines";
import ProbeRaisedLogLevel from "../../FeatureSet/Telemetry/Utils/ProbeRaisedLogLevel";
import FleetLogStream from "Common/Server/Utils/Fleet/FleetLogStream";
import logger from "Common/Server/Utils/Logger";
import { CHECK_IN_LOG_LINES_FIELD } from "Common/Types/Fleet/FleetLog";
import { FleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import type { SpyInstance } from "jest-mock";

/*
 * THE LOG LINES A PROBE'S /alive CARRIES (#12827): a global probe's are
 * kept for OneUptime Health > Diagnostic Logs, under its hostname; a
 * project's own probe's never are - its lines belong to its project. A
 * check-in that carries none costs no Postgres read, and a read that fails
 * never fails the check-in.
 */

const SENT: JSONObject = {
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
};

let isGlobalProbe: SpyInstance<typeof ProbeRaisedLogLevel.isGlobalProbe>;
let keepSentLines: SpyInstance<typeof FleetLogStream.keepSentLines>;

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
  keepSentLines = jest
    .spyOn(FleetLogStream, "keepSentLines")
    .mockImplementation((): void => {
      return undefined;
    });
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ProbeCheckInLogLines.keep", () => {
  test("keeps a global probe's lines as the probes'", async () => {
    const probeId: ObjectID = ObjectID.generate();

    ProbeCheckInLogLines.keep(probeId, { [CHECK_IN_LOG_LINES_FIELD]: SENT });
    await settle();

    expect(isGlobalProbe).toHaveBeenCalledWith(probeId);
    expect(keepSentLines).toHaveBeenCalledWith(FleetRole.Probe, SENT);
  });

  test("never keeps a project's own probe's", async () => {
    isGlobalProbe.mockResolvedValue(false);

    ProbeCheckInLogLines.keep(ObjectID.generate(), {
      [CHECK_IN_LOG_LINES_FIELD]: SENT,
    });
    await settle();

    expect(keepSentLines).not.toHaveBeenCalled();
  });

  test("a check-in without lines, or without a probe, reads nothing", async () => {
    ProbeCheckInLogLines.keep(ObjectID.generate(), {});
    ProbeCheckInLogLines.keep(ObjectID.generate(), undefined);
    ProbeCheckInLogLines.keep(null, { [CHECK_IN_LOG_LINES_FIELD]: SENT });
    await settle();

    expect(isGlobalProbe).not.toHaveBeenCalled();
    expect(keepSentLines).not.toHaveBeenCalled();
  });

  test("a read that fails keeps nothing, and never throws", async () => {
    isGlobalProbe.mockRejectedValue(new Error("Postgres is unreachable"));

    expect((): void => {
      ProbeCheckInLogLines.keep(ObjectID.generate(), {
        [CHECK_IN_LOG_LINES_FIELD]: SENT,
      });
    }).not.toThrow();
    await settle();

    expect(keepSentLines).not.toHaveBeenCalled();
    expect(logger.debug).toHaveBeenCalled();
  });
});
