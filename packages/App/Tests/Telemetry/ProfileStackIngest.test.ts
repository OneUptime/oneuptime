/*
 * The profiles worker writes a sample without its stack's frames once the
 * stack is stored (#12234), as ProfileStackStore decides. The worker runs
 * here down to the ClickHouse rows it would write: only entity discovery
 * and the fan-in writer are stubbed.
 *
 * Leaving the frames out is gated (PROFILE_SAMPLES_LEAVE_OUT_FRAMES): off
 * in this release, so a rollback to the release before loses none, and on
 * in the next (#12728). The first describe is this release, gate off:
 * every sample keeps its frames, and the stacks are stored beside them.
 * The other runs with the gate on, as the next release will:
 *
 *   - a stack's first samples carry their frames, and the stack is written
 *     to ProfileStackV1 once, kept as long as the samples may be;
 *   - once ClickHouse took it and it has settled, the stack's samples carry
 *     its hash and frame types alone; a stack with a "|" in a frame - what
 *     the hash joins frames with - never leaves them out;
 *   - a stack write ClickHouse refuses leaves the frames in.
 *
 * The reads over such samples are ProfileStackStoreClickhouse's.
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
    },
  };
});

// See ServerlessFunctionNameStamp.test.ts: nothing password-related here.
jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

import OtelIngestBaseService from "../../FeatureSet/Telemetry/Services/OtelIngestBaseService";
import OtelProfilesIngestService from "../../FeatureSet/Telemetry/Services/OtelProfilesIngestService";
import ProfileService from "Common/Server/Services/ProfileService";
import ProfileSampleService from "Common/Server/Services/ProfileSampleService";
import ProfileStackService, {
  ProfileStackService as ProfileStackServiceClass,
} from "Common/Server/Services/ProfileStackService";
import { TelemetryServiceMetadata } from "Common/Server/Services/OpenTelemetryIngestService";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import ProfileStackStore, {
  PROFILE_STACK_SETTLE_TIME_MS,
} from "Common/Server/Utils/Profile/ProfileStackStore";
import TelemetryFanInWriter, {
  FanInInsertTarget,
  FanInSubmitResult,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import crypto from "crypto";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

const PROJECT_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();

const MINUTE: number = 60 * 1000;

// The worker's clock, moved by the tests; the samples were taken at the real time.
let clock: number = Date.now();

const sampleTime: string = `${Date.now()}000000`;

// leaf first, as the profile's stack lists its locations
const HANDLE_ORDER: Array<string> = [
  "handleOrder@/app/src/orders.go:42",
  "main@/app/src/main.go:10",
];
const BITSET: Array<string> = [
  "std::operator|@/usr/include/c++/12/bitset:1500",
  "main@/app/src/main.go:10",
];

function hashOf(frames: Array<string>): string {
  return crypto.createHash("sha256").update(frames.join("|")).digest("hex");
}

// One profile: two samples of handleOrder's stack, one of the bitset's.
function profilesBody(): JSONObject {
  return {
    resourceProfiles: [
      {
        resource: {
          attributes: [
            { key: "service.name", value: { stringValue: "checkout" } },
          ],
        },
        scopeProfiles: [
          {
            scope: { name: "stack-store" },
            profiles: [
              {
                profileId: Buffer.from(
                  ObjectID.generate().toString().replace(/-/g, ""),
                  "hex",
                ).toString("base64"),
                startTimeUnixNano: sampleTime,
                endTimeUnixNano: sampleTime,
                attributes: [],
                profile: {
                  stringTable: [
                    "",
                    "cpu",
                    "nanoseconds",
                    "handleOrder",
                    "/app/src/orders.go",
                    "main",
                    "/app/src/main.go",
                    "std::operator|",
                    "/usr/include/c++/12/bitset",
                  ],
                  sampleType: [{ type: 1, unit: 2 }],
                  sample: [
                    {
                      stackIndex: 0,
                      value: ["5"],
                      timestampsUnixNano: [sampleTime],
                    },
                    {
                      stackIndex: 0,
                      value: ["3"],
                      timestampsUnixNano: [sampleTime],
                    },
                    {
                      stackIndex: 1,
                      value: ["2"],
                      timestampsUnixNano: [sampleTime],
                    },
                  ],
                  locationTable: [
                    { line: [{ functionIndex: 0, line: 42 }] },
                    { line: [{ functionIndex: 1, line: 10 }] },
                    { line: [{ functionIndex: 2, line: 1500 }] },
                  ],
                  functionTable: [
                    { name: 3, filename: 4 },
                    { name: 5, filename: 6 },
                    { name: 7, filename: 8 },
                  ],
                  stackTable: [
                    { locationIndices: [0, 1] },
                    { locationIndices: [2, 1] },
                  ],
                  linkTable: [],
                  attributeTable: [],
                  periodType: { type: 1, unit: 2 },
                  period: "1",
                },
              },
            ],
          },
        ],
      },
    ],
  };
}

function serviceMetadata(): TelemetryServiceMetadata {
  return {
    serviceName: "checkout",
    primaryEntityId: new ObjectID(SERVICE_ID.toString()),
    primaryEntityType: ServiceType.OpenTelemetry,
    dataRententionInDays: 15,
    serviceRetentionConfig: null,
    serviceRetentionInDays: null,
    projectRetentionConfig: null,
    projectRetentionInDays: 15,
  };
}

interface Written {
  profiles: Array<JSONObject>;
  samples: Array<JSONObject>;
  stacks: Array<JSONObject>;
}

let written: Written = { profiles: [], samples: [], stacks: [] };

// Whether ClickHouse takes the stacks' writes.
let takesStacks: boolean = true;

// One job, the clock at `minutes` past the start, its stack write settled.
async function ingestAt(minutes: number): Promise<Written> {
  written = { profiles: [], samples: [], stacks: [] };
  clock = start + minutes * MINUTE;

  await OtelProfilesIngestService.processProfilesFromQueue({
    projectId: PROJECT_ID,
    body: profilesBody(),
    headers: {},
  } as unknown as TelemetryRequest);
  await ProfileStackStore.whenIdle();

  return written;
}

function framesOf(rows: Array<JSONObject>): Array<unknown> {
  return rows.map((row: JSONObject): unknown => {
    return row["stacktrace"];
  });
}

let start: number = Date.now();

// The release's gate, as a test runs it (ProfileStackStore.isLeavingOutFrames).
let gateIsOn: boolean = true;
let gate: SpyInstance<typeof ProfileStackStore.isLeavingOutFrames>;

beforeEach(() => {
  start = Date.now();
  clock = start;
  takesStacks = true;
  gateIsOn = true;
  ProfileStackStore.forget();

  gate = jest
    .spyOn(ProfileStackStore, "isLeavingOutFrames")
    .mockImplementation((): boolean => {
      return gateIsOn;
    });

  const baseService: Record<string, unknown> =
    OtelIngestBaseService as unknown as Record<string, unknown>;
  const service: Record<string, () => unknown> =
    OtelProfilesIngestService as unknown as Record<string, () => unknown>;

  for (const property of Object.getOwnPropertyNames(OtelIngestBaseService)) {
    if (
      property.startsWith("autoDiscover") &&
      typeof baseService[property] === "function"
    ) {
      jest.spyOn(service, property).mockResolvedValue(null as never);
    }
  }

  jest
    .spyOn(service, "resolveTelemetryResource")
    .mockImplementation(async (): Promise<TelemetryServiceMetadata> => {
      return serviceMetadata();
    });
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return new Date(clock);
  });
  jest
    .spyOn(TelemetryFanInWriter, "submit")
    .mockImplementation(
      async (
        target: FanInInsertTarget,
        rows: Array<JSONObject>,
      ): Promise<FanInSubmitResult> => {
        if (target === ProfileService) {
          written.profiles.push(...rows);
        } else if (target === ProfileSampleService) {
          written.samples.push(...rows);
        } else if (target === ProfileStackService) {
          written.stacks.push(...rows);

          if (!takesStacks) {
            return {
              flushed: Promise.reject(
                new Error("Code: 241. MEMORY_LIMIT_EXCEEDED"),
              ),
            };
          }
        }

        return { flushed: Promise.resolve() };
      },
    );
});

afterEach(async () => {
  await ProfileStackStore.whenIdle();
  ProfileStackStore.forget();
  jest.restoreAllMocks();
});

describe("This release: the profiles worker keeps every sample's frames, and stores the stacks beside them", () => {
  test("its gate is off: a stored, settled stack's samples keep their frames, and the stack is stored once", async () => {
    // The release's own gate, not the tests'.
    gate.mockRestore();
    expect(ProfileStackStore.isLeavingOutFrames()).toBe(false);

    const first: Written = await ingestAt(0);

    expect(framesOf(first.samples)).toEqual([
      HANDLE_ORDER,
      HANDLE_ORDER,
      BITSET,
    ]);
    expect(
      first.stacks.map((row: JSONObject): unknown => {
        return row["stacktraceHash"];
      }),
    ).toEqual([hashOf(HANDLE_ORDER)]);

    // Settled: with the gate on, handleOrder's samples would carry no frames.
    const settled: Written = await ingestAt(
      PROFILE_STACK_SETTLE_TIME_MS / MINUTE + 1,
    );

    expect(framesOf(settled.samples)).toEqual([
      HANDLE_ORDER,
      HANDLE_ORDER,
      BITSET,
    ]);
    // Their hashes are written as with the gate on, and the stack not again.
    expect(
      settled.samples.map((row: JSONObject): unknown => {
        return row["stacktraceHash"];
      }),
    ).toEqual([hashOf(HANDLE_ORDER), hashOf(HANDLE_ORDER), hashOf(BITSET)]);
    expect(settled.stacks).toHaveLength(0);
  });
});

describe("The profiles worker writes a sample without its frames once its stack is stored", () => {
  test("a stack's first samples carry their frames, and the stack is written once, kept as long as they are", async () => {
    const first: Written = await ingestAt(0);

    expect(first.samples).toHaveLength(3);
    expect(framesOf(first.samples)).toEqual([
      HANDLE_ORDER,
      HANDLE_ORDER,
      BITSET,
    ]);
    expect(
      first.samples.map((row: JSONObject): unknown => {
        return row["stacktraceHash"];
      }),
    ).toEqual([hashOf(HANDLE_ORDER), hashOf(HANDLE_ORDER), hashOf(BITSET)]);

    // The bitset's "|" could join two stacks to one text: never stored.
    const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
      new Date(start),
      15,
    );

    expect(first.stacks).toEqual([
      {
        projectId: PROJECT_ID.toString(),
        stacktraceHash: hashOf(HANDLE_ORDER),
        stacktrace: HANDLE_ORDER,
        retentionDate: OneUptimeDate.toClickhouseDateTime(
          ProfileStackServiceClass.getStoredUntil(retentionDate),
        ),
      },
    ]);
  });

  test("until the stack's write has settled, its samples carry their frames; after, its hash and frame types alone", async () => {
    await ingestAt(0);

    const early: Written = await ingestAt(5);

    expect(framesOf(early.samples)).toEqual([
      HANDLE_ORDER,
      HANDLE_ORDER,
      BITSET,
    ]);
    // Stored: not written again.
    expect(early.stacks).toHaveLength(0);

    const settled: Written = await ingestAt(
      PROFILE_STACK_SETTLE_TIME_MS / MINUTE + 1,
    );

    expect(framesOf(settled.samples)).toEqual([[], [], BITSET]);
    expect(settled.stacks).toHaveLength(0);

    // Everything else about the samples is as it was.
    for (let index: number = 0; index < 3; index++) {
      const before: JSONObject = { ...early.samples[index]! };
      const after: JSONObject = { ...settled.samples[index]! };

      expect(after["stacktraceHash"]).toBe(before["stacktraceHash"]);
      expect(after["frameTypes"]).toEqual(before["frameTypes"]);
      expect(after["value"]).toBe(before["value"]);
      expect(after["primaryEntityId"]).toBe(before["primaryEntityId"]);
    }
  });

  test("a stack write ClickHouse refuses leaves the frames in, and the stack is written again", async () => {
    const warned: Array<unknown> = [];

    jest.spyOn(logger, "warn").mockImplementation((message: unknown): void => {
      warned.push(message);
    });

    takesStacks = false;
    await ingestAt(0);

    // Logged, never thrown: the job went on to write its samples.
    expect(warned[0]).toBe(
      "ProfileStackStore: ClickHouse did not take 1 profile stack(s); their samples keep their frames, and each stack is stored again when next sampled.",
    );

    takesStacks = true;
    const later: Written = await ingestAt(
      PROFILE_STACK_SETTLE_TIME_MS / MINUTE + 1,
    );

    expect(framesOf(later.samples)).toEqual([
      HANDLE_ORDER,
      HANDLE_ORDER,
      BITSET,
    ]);
    expect(later.stacks).toHaveLength(1);
  });
});
