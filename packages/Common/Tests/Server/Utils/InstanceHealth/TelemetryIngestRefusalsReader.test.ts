import { readTelemetryIngestRefusals } from "../../../../Server/Utils/InstanceHealth/TelemetryIngestRefusalsReader";
import { TelemetryIngestRefusalsFleet } from "../../../../Server/Utils/Telemetry/TelemetryIngestRefusalsFleet";
import { TelemetryIngestSheddingSettings } from "../../../../Server/Utils/Telemetry/TelemetryIngestShedding";
import logger from "../../../../Server/Utils/Logger";
import {
  TelemetryIngestRefusalSignal,
  TelemetryIngestRefusals,
  TelemetryIngestRefusalsSnapshot,
} from "../../../../Types/Telemetry/TelemetryIngestRefusals";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT ONEUPTIME HEALTH READS OF THE TELEMETRY REFUSED NOW (#12764): every
 * refusing process's snapshot, added up, each refused project named as the
 * master admin knows it, with the limits this process has. What cannot be
 * read is said, never taken for nothing refused.
 */

const ACME: string = "863451e2-ca8c-4511-9e8b-322596eea195";
const BETA: string = "5d9cb7a4-1c3e-4b0f-9f6e-0d2a7c1b9e11";

const SETTINGS: TelemetryIngestSheddingSettings = {
  projectQueueLimit: 5000,
  valkeyMemoryLimitPercent: 80,
  sampleSize: 1000,
  refreshIntervalMs: 10_000,
  retryAfterSeconds: 30,
};

const snapshot: (
  overrides: Partial<TelemetryIngestRefusalsSnapshot>,
) => TelemetryIngestRefusalsSnapshot = (
  overrides: Partial<TelemetryIngestRefusalsSnapshot>,
): TelemetryIngestRefusalsSnapshot => {
  return {
    process: "ingest-1:7",
    readAt: Date.parse("2026-12-04T12:00:00Z"),
    projectQueueLimit: 5000,
    valkeyMemoryLimitPercent: 80,
    isRefusingAll: false,
    usedMemoryInBytes: 100,
    maxMemoryInBytes: 1000,
    isQueueValkeySeparate: false,
    projects: [],
    ...overrides,
  };
};

// A fleet that reads these snapshots, or fails as Valkey does.
const fleetReading: (
  read: () => Promise<Array<TelemetryIngestRefusalsSnapshot>>,
) => TelemetryIngestRefusalsFleet = (
  read: () => Promise<Array<TelemetryIngestRefusalsSnapshot>>,
): TelemetryIngestRefusalsFleet => {
  return { readSnapshots: read } as unknown as TelemetryIngestRefusalsFleet;
};

const readSettings: () => TelemetryIngestSheddingSettings =
  (): TelemetryIngestSheddingSettings => {
    return SETTINGS;
  };

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what the processes refuse", () => {
  test("is added up, each project named, with this process's limits", async () => {
    const askedFor: Array<Array<string>> = [];

    const refusals: TelemetryIngestRefusals = await readTelemetryIngestRefusals(
      {
        readSettings: readSettings,
        fleet: fleetReading(
          async (): Promise<Array<TelemetryIngestRefusalsSnapshot>> => {
            return [
              snapshot({
                process: "ingest-1:7",
                projects: [
                  {
                    projectId: ACME,
                    signal: TelemetryIngestRefusalSignal.Logs,
                    estimatedQueuedBatches: 6000,
                  },
                ],
              }),
              snapshot({
                process: "ingest-2:7",
                projects: [
                  {
                    projectId: ACME,
                    signal: TelemetryIngestRefusalSignal.Logs,
                    estimatedQueuedBatches: 7000,
                  },
                  {
                    projectId: BETA,
                    signal: TelemetryIngestRefusalSignal.Traces,
                    estimatedQueuedBatches: 5500,
                  },
                ],
              }),
            ];
          },
        ),
        readProjectNames: async (
          projectIds: Array<string>,
        ): Promise<Map<string, string>> => {
          askedFor.push(projectIds);
          return new Map([[ACME, "Acme"]]);
        },
      },
    );

    expect(askedFor).toEqual([[ACME, BETA]]);
    expect(refusals).toEqual({
      valkeyMemoryLimitPercent: 80,
      projectQueueLimit: 5000,
      isRead: true,
      refusingAll: null,
      projects: [
        {
          projectId: ACME,
          projectName: "Acme",
          signal: TelemetryIngestRefusalSignal.Logs,
          estimatedQueuedBatches: 7000,
          projectQueueLimit: 5000,
        },
        {
          projectId: BETA,
          projectName: null,
          signal: TelemetryIngestRefusalSignal.Traces,
          estimatedQueuedBatches: 5500,
          projectQueueLimit: 5000,
        },
      ],
    });
  });

  test("nothing refused reads no names", async () => {
    let askedForNames: boolean = false;

    const refusals: TelemetryIngestRefusals = await readTelemetryIngestRefusals(
      {
        readSettings: readSettings,
        fleet: fleetReading(
          async (): Promise<Array<TelemetryIngestRefusalsSnapshot>> => {
            return [];
          },
        ),
        readProjectNames: async (): Promise<Map<string, string>> => {
          askedForNames = true;
          return new Map();
        },
      },
    );

    expect(askedForNames).toBe(false);
    expect(refusals.isRead).toBe(true);
    expect(refusals.projects).toEqual([]);
    expect(refusals.refusingAll).toBeNull();
  });

  test("names that cannot be read leave each project named by its id", async () => {
    const refusals: TelemetryIngestRefusals = await readTelemetryIngestRefusals(
      {
        readSettings: readSettings,
        fleet: fleetReading(
          async (): Promise<Array<TelemetryIngestRefusalsSnapshot>> => {
            return [
              snapshot({
                projects: [
                  {
                    projectId: ACME,
                    signal: TelemetryIngestRefusalSignal.Metrics,
                    estimatedQueuedBatches: 9000,
                  },
                ],
              }),
            ];
          },
        ),
        readProjectNames: async (): Promise<Map<string, string>> => {
          throw new Error("Connection terminated unexpectedly");
        },
      },
    );

    expect(refusals.isRead).toBe(true);
    expect(refusals.projects[0]!.projectName).toBeNull();
    expect(logger.error).toHaveBeenCalledWith(
      "AdminHealth: could not read the names of the projects whose telemetry is refused; they are named by their ids.",
    );
  });
});

describe("what cannot be read", () => {
  test("is said with the limits, never as nothing refused", async () => {
    const refusals: TelemetryIngestRefusals = await readTelemetryIngestRefusals(
      {
        readSettings: readSettings,
        fleet: fleetReading(
          async (): Promise<Array<TelemetryIngestRefusalsSnapshot>> => {
            throw new Error("Connection is closed.");
          },
        ),
      },
    );

    expect(refusals).toEqual({
      valkeyMemoryLimitPercent: 80,
      projectQueueLimit: 5000,
      isRead: false,
      refusingAll: null,
      projects: [],
    });
    expect(logger.error).toHaveBeenCalledWith(
      "AdminHealth: could not read what the processes that take telemetry refuse, so it is not checked.",
    );
  });
});
