import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "../../../Types/JSON";
import TelemetryIngestRefusalsUtil, {
  TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS,
  TelemetryIngestRefusalSignal,
  TelemetryIngestRefusals,
  TelemetryIngestRefusalsSnapshot,
} from "../../../Types/Telemetry/TelemetryIngestRefusals";

/*
 * WHAT THE PROCESSES THAT TAKE TELEMETRY REFUSE, ADDED UP (#12764): each
 * process that refuses anything writes what to Valkey; OneUptime Health
 * reads every process's and makes one refusal of a project however many
 * pods refuse it.
 */

const FLOODING: string = "863451e2-ca8c-4511-9e8b-322596eea195";
const OTHER: string = "5d3b0f1a-0000-4000-8000-000000000071";
const GB: number = 1000 * 1000 * 1000;

function snapshot(
  overrides: Partial<TelemetryIngestRefusalsSnapshot> = {},
): TelemetryIngestRefusalsSnapshot {
  return {
    process: "app-1:7",
    readAt: Date.parse("2026-12-04T10:00:00Z"),
    projectQueueLimit: 10_000,
    valkeyMemoryLimitPercent: 85,
    isRefusingAll: false,
    usedMemoryInBytes: GB,
    maxMemoryInBytes: 2 * GB,
    isQueueValkeySeparate: false,
    projects: [],
    ...overrides,
  };
}

const LIMITS: { valkeyMemoryLimitPercent: number; projectQueueLimit: number } =
  { valkeyMemoryLimitPercent: 85, projectQueueLimit: 10_000 };

describe("reading what a process wrote", () => {
  test("a snapshot round-trips through JSON", () => {
    const written: TelemetryIngestRefusalsSnapshot = snapshot({
      projects: [
        {
          projectId: FLOODING,
          signal: TelemetryIngestRefusalSignal.Metrics,
          estimatedQueuedBatches: 650_000,
        },
      ],
    });

    expect(
      TelemetryIngestRefusalsUtil.parseSnapshot(JSON.stringify(written)),
    ).toEqual(written);
    expect(TelemetryIngestRefusalsUtil.parseSnapshot(written)).toEqual(written);
  });

  test("anything not in its shape says nothing", () => {
    expect(TelemetryIngestRefusalsUtil.parseSnapshot("not json")).toBeNull();
    expect(TelemetryIngestRefusalsUtil.parseSnapshot("[]")).toBeNull();
    expect(TelemetryIngestRefusalsUtil.parseSnapshot(null)).toBeNull();
    expect(
      TelemetryIngestRefusalsUtil.parseSnapshot({
        ...snapshot(),
        process: "",
      }),
    ).toBeNull();
    expect(
      TelemetryIngestRefusalsUtil.parseSnapshot({
        ...snapshot(),
        isRefusingAll: "yes",
      }),
    ).toBeNull();
    expect(
      TelemetryIngestRefusalsUtil.parseSnapshot({
        ...snapshot(),
        projectQueueLimit: -1,
      }),
    ).toBeNull();
    expect(
      TelemetryIngestRefusalsUtil.parseSnapshot({
        ...snapshot(),
        projects: "none",
      }),
    ).toBeNull();
  });

  test("a refusal it cannot read is left out, and the rest kept", () => {
    const read: TelemetryIngestRefusalsSnapshot | null =
      TelemetryIngestRefusalsUtil.parseSnapshot({
        ...snapshot(),
        projects: [
          {
            projectId: "not-a-project",
            signal: "logs",
            estimatedQueuedBatches: 1,
          },
          { projectId: FLOODING, signal: "emails", estimatedQueuedBatches: 1 },
          { projectId: FLOODING, signal: "logs", estimatedQueuedBatches: -5 },
          {
            projectId: FLOODING.toUpperCase(),
            signal: "logs",
            estimatedQueuedBatches: 12_000.4,
          },
        ],
      });

    expect(read?.projects).toEqual([
      {
        projectId: FLOODING,
        signal: TelemetryIngestRefusalSignal.Logs,
        estimatedQueuedBatches: 12_000,
      },
    ]);
  });

  test("memory it did not read is null, and a snapshot of too many refusals is cut short", () => {
    const read: TelemetryIngestRefusalsSnapshot | null =
      TelemetryIngestRefusalsUtil.parseSnapshot({
        ...snapshot(),
        usedMemoryInBytes: "a lot",
        maxMemoryInBytes: undefined,
        projects: Array.from(
          { length: TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS + 20 },
          (): JSONObject => {
            return {
              projectId: FLOODING,
              signal: "logs",
              estimatedQueuedBatches: 1,
            };
          },
        ),
      });

    expect(read?.usedMemoryInBytes).toBeNull();
    expect(read?.maxMemoryInBytes).toBeNull();
    expect(read?.projects).toHaveLength(TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS);
  });
});

describe("adding up every process's", () => {
  test("a project every pod refuses is one refusal, with the most any pod estimates", () => {
    const refusals: TelemetryIngestRefusals = TelemetryIngestRefusalsUtil.merge(
      {
        snapshots: [1, 2, 3].map(
          (pod: number): TelemetryIngestRefusalsSnapshot => {
            return snapshot({
              process: `ingest-${pod}:1`,
              projects: [
                {
                  projectId: FLOODING,
                  signal: TelemetryIngestRefusalSignal.Metrics,
                  estimatedQueuedBatches: 12_000 + pod * 100,
                },
              ],
            });
          },
        ),
        ...LIMITS,
      },
    );

    expect(refusals.isRead).toBe(true);
    expect(refusals.refusingAll).toBeNull();
    expect(refusals.projects).toEqual([
      {
        projectId: FLOODING,
        projectName: null,
        signal: TelemetryIngestRefusalSignal.Metrics,
        estimatedQueuedBatches: 12_300,
        projectQueueLimit: 10_000,
      },
    ]);
  });

  test("each project's signal is its own refusal, the most waiting first", () => {
    const refusals: TelemetryIngestRefusals = TelemetryIngestRefusalsUtil.merge(
      {
        snapshots: [
          snapshot({
            projects: [
              {
                projectId: OTHER,
                signal: TelemetryIngestRefusalSignal.Logs,
                estimatedQueuedBatches: 11_000,
              },
              {
                projectId: FLOODING,
                signal: TelemetryIngestRefusalSignal.Metrics,
                estimatedQueuedBatches: 650_000,
              },
            ],
          }),
          snapshot({
            process: "app-2:7",
            projects: [
              {
                projectId: FLOODING,
                signal: TelemetryIngestRefusalSignal.Traces,
                estimatedQueuedBatches: 20_000,
              },
            ],
          }),
        ],
        ...LIMITS,
      },
    );

    expect(
      refusals.projects.map(
        (project: { projectId: string; signal: string }): string => {
          return `${project.projectId}:${project.signal}`;
        },
      ),
    ).toEqual([`${FLOODING}:metrics`, `${FLOODING}:traces`, `${OTHER}:logs`]);
  });

  test("every project is refused while any process says so, with the fullest reading of its Valkey", () => {
    const refusals: TelemetryIngestRefusals = TelemetryIngestRefusalsUtil.merge(
      {
        snapshots: [
          snapshot({ process: "a:1" }),
          snapshot({
            process: "b:1",
            isRefusingAll: true,
            usedMemoryInBytes: 1.74 * GB,
            maxMemoryInBytes: 2 * GB,
            isQueueValkeySeparate: true,
          }),
          snapshot({
            process: "c:1",
            isRefusingAll: true,
            usedMemoryInBytes: 1.8 * GB,
            maxMemoryInBytes: 2 * GB,
            isQueueValkeySeparate: true,
          }),
        ],
        ...LIMITS,
      },
    );

    expect(refusals.refusingAll).toEqual({
      usedMemoryInBytes: 1.8 * GB,
      maxMemoryInBytes: 2 * GB,
      valkeyMemoryLimitPercent: 85,
      isQueueValkeySeparate: true,
    });
  });

  test("no process refusing anything is nothing refused; what could not be read says so", () => {
    expect(
      TelemetryIngestRefusalsUtil.merge({ snapshots: [], ...LIMITS }),
    ).toEqual({ ...LIMITS, isRead: true, refusingAll: null, projects: [] });
    expect(TelemetryIngestRefusalsUtil.unread(LIMITS)).toEqual({
      ...LIMITS,
      isRead: false,
      refusingAll: null,
      projects: [],
    });
  });

  test("a snapshot that refuses nothing is not a refusal", () => {
    expect(TelemetryIngestRefusalsUtil.isRefusingAnything(snapshot())).toBe(
      false,
    );
    expect(
      TelemetryIngestRefusalsUtil.isRefusingAnything(
        snapshot({ isRefusingAll: true }),
      ),
    ).toBe(true);
  });
});
