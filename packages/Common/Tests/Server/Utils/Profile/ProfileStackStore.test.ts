import { PROFILE_STACK_RETENTION_STEP_IN_DAYS } from "../../../../Models/AnalyticsModels/ProfileStack";
import ProfileStackService, {
  PROFILE_SAMPLE_ON_DISK_PAST_RETENTION_IN_DAYS,
  ProfileStackService as ProfileStackServiceClass,
} from "../../../../Server/Services/ProfileStackService";
import ProfileStackStore, {
  MAX_PROFILE_STACK_WRITES_IN_FLIGHT,
  PROFILE_SAMPLES_LEAVE_OUT_FRAMES,
  PROFILE_STACK_FRAME_SEPARATOR,
  PROFILE_STACK_SETTLE_TIME_MS,
  ProfileStackBatch,
} from "../../../../Server/Utils/Profile/ProfileStackStore";
import TelemetryFanInWriter, {
  FanInInsertTarget,
  FanInSubmitOptions,
  FanInSubmitResult,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * INGEST'S HALF OF STORING EACH PROFILE STACK ONCE (#12234).
 *
 * A sample is written without its stack's frames only once this process
 * knows the stack is in ProfileStackV1, for at least as long as the sample
 * may be on disk, and every replica has had time to read it. Pinned here
 * with the fan-in writer replaced:
 *
 *   - how long a stack's row is kept: past the last day its samples may be
 *     on disk, rounded up to a boundary the week's writers share;
 *   - a stack's first samples keep their frames, and it is written once,
 *     for as long as they are kept, acked as ClickHouse wrote it;
 *   - its samples leave their frames out once the write is acked and has
 *     settled, not before, and only while the row is kept as long as they
 *     are; a sample kept longer has the stack written again;
 *   - a write ClickHouse refuses, one never sent because too many are in
 *     flight, a stack whose frames hold the hash's separator: the samples
 *     keep their frames, and nothing is thrown or waited for.
 *
 * The rows as ClickHouse stores and folds them, and the reads over samples
 * written either way, are App's ProfileStackStoreClickhouse suite.
 *
 * Leaving frames out is gated (PROFILE_SAMPLES_LEAVE_OUT_FRAMES): off in
 * the release that adds ProfileStackV1, which keeps every sample's frames
 * so a rollback to the release before loses none, and on in the release
 * after (#12728). The first describe pins this release's gate, off; the
 * rest run with it on, as that release will.
 */

const DAY: number = 24 * 60 * 60 * 1000;
const MINUTE: number = 60 * 1000;

const PROJECT: string = "12234000-0000-4000-8000-0000000000a1";
const OTHER_PROJECT: string = "12234000-0000-4000-8000-0000000000a2";

const HANDLE_ORDER: Array<string> = [
  "handleOrder@/app/src/orders.go:42",
  "serve@/app/src/server.go:88",
  "main@/app/src/main.go:10",
];
const MARSHAL: Array<string> = [
  "json.Marshal@/usr/local/go/src/encoding/json/encode.go:160",
  "handleOrder@/app/src/orders.go:42",
  "main@/app/src/main.go:10",
];

/*
 * The boundaries fall every seven days since the epoch: on Thursdays,
 * 00:00 UTC. 2026-12-03 is one.
 */
const THURSDAY: number = Date.UTC(2026, 11, 3);

// What ingest hashes a stack's frames with (OtelProfilesIngestService).
function hashOf(frames: Array<string>): string {
  return `hash-of-${frames.join(PROFILE_STACK_FRAME_SEPARATOR)}`;
}

// The clock every part of the store reads, moved by the tests.
let clock: number = Date.UTC(2026, 11, 4, 12, 0, 0);

interface Submitted {
  target: FanInInsertTarget;
  rows: Array<JSONObject>;
  options: FanInSubmitOptions | undefined;
}

let submitted: Array<Submitted> = [];

// A write ClickHouse is yet to answer: settle it with take() or refuse().
interface PendingWrite {
  take: () => void;
  refuse: (error: Error) => void;
}

let pending: Array<PendingWrite> = [];

type Answer = "take" | "refuse" | "hold" | "throw";

let answer: Answer = "take";

function stubSubmit(): void {
  jest
    .spyOn(TelemetryFanInWriter, "submit")
    .mockImplementation(
      async (
        target: FanInInsertTarget,
        rows: Array<JSONObject>,
        options?: FanInSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        submitted.push({ target, rows, options });

        if (answer === "throw") {
          throw new Error("The fan-in writer is shutting down.");
        }

        if (answer === "refuse") {
          return {
            flushed: Promise.reject(
              new Error("Code: 241. MEMORY_LIMIT_EXCEEDED"),
            ),
          };
        }

        if (answer === "hold") {
          return {
            flushed: new Promise<void>(
              (resolve: () => void, reject: (error: Error) => void): void => {
                pending.push({ take: resolve, refuse: reject });
              },
            ),
          };
        }

        return { flushed: Promise.resolve() };
      },
    );
}

interface SampleOf {
  frames: Array<string>;
  // When the sample is dropped.
  retentionDate: Date;
  projectId?: string | undefined;
  hash?: string | undefined;
}

function leavesOutFrames(batch: ProfileStackBatch, sample: SampleOf): boolean {
  return batch.leavesOutFrames({
    projectId: sample.projectId || PROJECT,
    stacktraceHash:
      sample.hash === undefined ? hashOf(sample.frames) : sample.hash,
    frames: sample.frames,
    retentionDate: sample.retentionDate,
    now: new Date(clock),
  });
}

// A sample kept 15 days from the clock, as a project with 15 days' retention keeps one.
function keptFifteenDays(frames: Array<string>): SampleOf {
  return { frames, retentionDate: new Date(clock + 15 * DAY) };
}

// One job: its samples, then its stacks handed over and written.
async function ingest(samples: Array<SampleOf>): Promise<Array<boolean>> {
  const batch: ProfileStackBatch = new ProfileStackBatch();
  const leftOut: Array<boolean> = samples.map((sample: SampleOf): boolean => {
    return leavesOutFrames(batch, sample);
  });

  batch.write();
  await ProfileStackStore.whenIdle();

  return leftOut;
}

// The release's gate, as the tests run it: on, unless a test turns it off.
let gateIsOn: boolean = true;
let gate: SpyInstance<typeof ProfileStackStore.isLeavingOutFrames>;

beforeEach(() => {
  clock = Date.UTC(2026, 11, 4, 12, 0, 0);
  submitted = [];
  pending = [];
  answer = "take";
  ProfileStackStore.forget();

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return clock;
  });
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return new Date(clock);
  });
  stubSubmit();

  gateIsOn = true;
  gate = jest
    .spyOn(ProfileStackStore, "isLeavingOutFrames")
    .mockImplementation((): boolean => {
      return gateIsOn;
    });
});

afterEach(async () => {
  for (const write of pending) {
    write.take();
  }

  await ProfileStackStore.whenIdle();
  ProfileStackStore.forget();
  jest.restoreAllMocks();
});

describe("This release keeps every sample's frames: its gate is off", () => {
  test("the gate is off, and a batch takes the release's: a stored, settled stack's samples keep their frames", async () => {
    gate.mockRestore();

    expect(PROFILE_SAMPLES_LEAVE_OUT_FRAMES).toBe(false);
    expect(ProfileStackStore.isLeavingOutFrames()).toBe(false);

    expect(await ingest([keptFifteenDays(HANDLE_ORDER)])).toEqual([false]);

    // Stored and settled: with the gate on, these would leave their frames out.
    clock += PROFILE_STACK_SETTLE_TIME_MS;
    expect(
      await ingest([
        keptFifteenDays(HANDLE_ORDER),
        keptFifteenDays(HANDLE_ORDER),
      ]),
    ).toEqual([false, false]);

    clock += 3 * DAY;
    expect(await ingest([keptFifteenDays(HANDLE_ORDER)])).toEqual([false]);
  });

  test("the stacks are stored as with the gate on: once, for as long as their samples are kept, and again for a sample kept longer", async () => {
    gateIsOn = false;

    await ingest([keptFifteenDays(HANDLE_ORDER), keptFifteenDays(MARSHAL)]);

    expect(submitted).toHaveLength(1);
    expect(
      submitted[0]!.rows.map((row: JSONObject): unknown => {
        return row["stacktraceHash"];
      }),
    ).toEqual([hashOf(HANDLE_ORDER), hashOf(MARSHAL)]);

    // Stored already: not written again, and the frames are kept.
    clock += PROFILE_STACK_SETTLE_TIME_MS;
    expect(await ingest([keptFifteenDays(HANDLE_ORDER)])).toEqual([false]);
    expect(submitted).toHaveLength(1);

    // A sample kept a year: its stack is written again, for as long.
    const keptAYear: Date = new Date(clock + 365 * DAY);

    expect(
      await ingest([{ frames: HANDLE_ORDER, retentionDate: keptAYear }]),
    ).toEqual([false]);
    expect(submitted).toHaveLength(2);
    expect(submitted[1]!.rows[0]!["retentionDate"]).toBe(
      OneUptimeDate.toClickhouseDateTime(
        ProfileStackServiceClass.getStoredUntil(keptAYear),
      ),
    );
  });

  test("a batch given a gate keeps to it, whatever the release's", async () => {
    gateIsOn = false;
    expect(await ingest([keptFifteenDays(HANDLE_ORDER)])).toEqual([false]);
    clock += PROFILE_STACK_SETTLE_TIME_MS;

    expect(
      leavesOutFrames(
        new ProfileStackBatch({ leavesOutFrames: true }),
        keptFifteenDays(HANDLE_ORDER),
      ),
    ).toBe(true);

    gateIsOn = true;
    expect(
      leavesOutFrames(
        new ProfileStackBatch({ leavesOutFrames: false }),
        keptFifteenDays(HANDLE_ORDER),
      ),
    ).toBe(false);
  });
});

describe("How long a stack's row is kept", () => {
  test("past the last day its samples may be on disk, to the next boundary of seven days", () => {
    expect(PROFILE_STACK_RETENTION_STEP_IN_DAYS).toBe(7);
    expect(PROFILE_SAMPLE_ON_DISK_PAST_RETENTION_IN_DAYS).toBe(2);

    for (const [retention, storedUntil] of [
      // On disk until Sunday the 6th: kept until Thursday the 10th.
      ["2026-12-04T13:00:00.000Z", "2026-12-10T00:00:00.000Z"],
      // On disk until Thursday the 10th, midnight: a boundary, kept until then.
      ["2026-12-08T00:00:00.000Z", "2026-12-10T00:00:00.000Z"],
      // A second later: the next boundary.
      ["2026-12-08T00:00:01.000Z", "2026-12-17T00:00:00.000Z"],
      ["2026-12-10T00:00:00.000Z", "2026-12-17T00:00:00.000Z"],
      // A year's retention.
      ["2027-12-04T12:00:00.000Z", "2027-12-09T00:00:00.000Z"],
    ] as Array<[string, string]>) {
      expect(
        ProfileStackServiceClass.getStoredUntil(
          new Date(retention),
        ).toISOString(),
      ).toBe(storedUntil);
    }
  });

  test("never before a sample may leave the disk, and at most a step after", () => {
    for (let hour: number = 0; hour < 24 * 30; hour += 7) {
      const retention: Date = new Date(THURSDAY + hour * 60 * MINUTE + 12_345);
      const storedUntil: number =
        ProfileStackServiceClass.getStoredUntil(retention).getTime();
      const lastOnDisk: number = retention.getTime() + 2 * DAY;

      expect(storedUntil).toBeGreaterThanOrEqual(lastOnDisk);
      expect(storedUntil).toBeLessThan(lastOnDisk + 7 * DAY);
      // On a boundary every writer shares: their rows land in one partition and fold.
      expect((storedUntil - THURSDAY) % (7 * DAY)).toBe(0);
    }
  });
});

describe("A stack's first samples", () => {
  test("keep their frames, and the stack is written once, for as long as they are kept, acked as ClickHouse wrote it", async () => {
    const retentionDate: Date = new Date("2026-12-10T08:00:00.000Z");
    const leftOut: Array<boolean> = await ingest([
      { frames: HANDLE_ORDER, retentionDate },
      { frames: HANDLE_ORDER, retentionDate },
      { frames: MARSHAL, retentionDate },
    ]);

    expect(leftOut).toEqual([false, false, false]);
    expect(submitted).toHaveLength(1);
    expect(submitted[0]!.target).toBe(ProfileStackService);
    expect(submitted[0]!.rows).toEqual([
      {
        projectId: PROJECT,
        stacktraceHash: hashOf(HANDLE_ORDER),
        stacktrace: HANDLE_ORDER,
        retentionDate: "2026-12-17 00:00:00",
      },
      {
        projectId: PROJECT,
        stacktraceHash: hashOf(MARSHAL),
        stacktrace: MARSHAL,
        retentionDate: "2026-12-17 00:00:00",
      },
    ]);
    /*
     * Acked once ClickHouse wrote the rows, whatever the install's async
     * insert setting, and never held while ClickHouse refuses them.
     */
    expect(submitted[0]!.options).toEqual({
      clickhouseSettings: { wait_for_async_insert: 1 },
      mayBeHeld: false,
    });
  });

  test("of two projects are written for each, apart", async () => {
    await ingest([
      keptFifteenDays(HANDLE_ORDER),
      { ...keptFifteenDays(HANDLE_ORDER), projectId: OTHER_PROJECT },
    ]);

    expect(
      submitted[0]!.rows.map((row: JSONObject): unknown => {
        return row["projectId"];
      }),
    ).toEqual([PROJECT, OTHER_PROJECT]);

    clock += PROFILE_STACK_SETTLE_TIME_MS;

    const batch: ProfileStackBatch = new ProfileStackBatch();

    expect(leavesOutFrames(batch, keptFifteenDays(HANDLE_ORDER))).toBe(true);
    expect(
      leavesOutFrames(batch, {
        ...keptFifteenDays(HANDLE_ORDER),
        projectId: OTHER_PROJECT,
      }),
    ).toBe(true);
    // A third project's samples of the stack are its own.
    expect(
      leavesOutFrames(batch, {
        ...keptFifteenDays(HANDLE_ORDER),
        projectId: "12234000-0000-4000-8000-0000000000a3",
      }),
    ).toBe(false);
  });
});

describe("A stored stack's samples", () => {
  test("leave their frames out once the write has settled, and not before", async () => {
    await ingest([keptFifteenDays(HANDLE_ORDER)]);

    // Acked a moment ago: a replica may not have the row yet.
    clock += MINUTE;
    let batch: ProfileStackBatch = new ProfileStackBatch();
    expect(leavesOutFrames(batch, keptFifteenDays(HANDLE_ORDER))).toBe(false);
    // Nor is it written again: it is stored.
    expect(batch.size).toBe(0);

    clock += PROFILE_STACK_SETTLE_TIME_MS - MINUTE;
    batch = new ProfileStackBatch();
    expect(leavesOutFrames(batch, keptFifteenDays(HANDLE_ORDER))).toBe(true);
    expect(batch.size).toBe(0);

    // And go on doing so, a day later.
    clock += DAY;
    batch = new ProfileStackBatch();
    expect(leavesOutFrames(batch, keptFifteenDays(HANDLE_ORDER))).toBe(true);
    batch.write();
    await ProfileStackStore.whenIdle();
    expect(submitted).toHaveLength(1);
  });

  test("of a project kept longer keep their frames, and the stack is written again for them", async () => {
    await ingest([keptFifteenDays(HANDLE_ORDER)]);
    clock += PROFILE_STACK_SETTLE_TIME_MS;

    // Kept a year: past the row.
    const keptAYear: SampleOf = {
      frames: HANDLE_ORDER,
      retentionDate: new Date(clock + 365 * DAY),
    };
    const leftOut: Array<boolean> = await ingest([keptAYear]);

    expect(leftOut).toEqual([false]);
    expect(submitted).toHaveLength(2);
    expect(submitted[1]!.rows[0]!["retentionDate"]).toBe(
      OneUptimeDate.toClickhouseDateTime(
        ProfileStackServiceClass.getStoredUntil(keptAYear.retentionDate),
      ),
    );

    /*
     * The row already there is kept well past the new one's settling, so
     * the year's samples leave their frames out at once: a read finds that
     * row until the new one has settled, and the new one after.
     */
    clock += MINUTE;
    const batch: ProfileStackBatch = new ProfileStackBatch();
    expect(leavesOutFrames(batch, keptAYear)).toBe(true);
    expect(leavesOutFrames(batch, keptFifteenDays(HANDLE_ORDER))).toBe(true);
  });

  test("written again as their row's retention comes near wait for the new row to settle", async () => {
    await ingest([keptFifteenDays(HANDLE_ORDER)]);

    const storedUntil: number = ProfileStackServiceClass.getStoredUntil(
      keptFifteenDays(HANDLE_ORDER).retentionDate,
    ).getTime();

    // Five minutes before the row is dropped, a sample kept two weeks more.
    clock = storedUntil - 5 * MINUTE;
    const later: SampleOf = keptFifteenDays(HANDLE_ORDER);

    expect(await ingest([later])).toEqual([false]);
    expect(submitted).toHaveLength(2);

    // The old row goes before the new one has settled: the frames stay in until it has.
    clock += MINUTE;
    let batch: ProfileStackBatch = new ProfileStackBatch();
    expect(leavesOutFrames(batch, later)).toBe(false);
    expect(batch.size).toBe(0);

    clock += PROFILE_STACK_SETTLE_TIME_MS;
    batch = new ProfileStackBatch();
    expect(leavesOutFrames(batch, later)).toBe(true);
  });

  test("are written with their frames again once the process forgets the stack, as after a restart", async () => {
    await ingest([keptFifteenDays(HANDLE_ORDER)]);
    clock += PROFILE_STACK_SETTLE_TIME_MS;

    ProfileStackStore.forget();

    expect(await ingest([keptFifteenDays(HANDLE_ORDER)])).toEqual([false]);
    expect(submitted).toHaveLength(2);
  });
});

describe("A stack being written", () => {
  test("is written once, however many jobs sample it while the write is on its way", async () => {
    answer = "hold";

    const first: ProfileStackBatch = new ProfileStackBatch();
    expect(leavesOutFrames(first, keptFifteenDays(HANDLE_ORDER))).toBe(false);
    first.write();

    const second: ProfileStackBatch = new ProfileStackBatch();
    expect(leavesOutFrames(second, keptFifteenDays(HANDLE_ORDER))).toBe(false);
    expect(second.size).toBe(0);
    second.write();

    expect(submitted).toHaveLength(1);
    pending[0]!.take();
    pending = [];
    await ProfileStackStore.whenIdle();

    clock += PROFILE_STACK_SETTLE_TIME_MS;
    expect(
      leavesOutFrames(new ProfileStackBatch(), keptFifteenDays(HANDLE_ORDER)),
    ).toBe(true);
  });

  test("for a shorter time than a job's samples need is written again for them", async () => {
    answer = "hold";

    const first: ProfileStackBatch = new ProfileStackBatch();
    leavesOutFrames(first, keptFifteenDays(HANDLE_ORDER));
    first.write();

    const second: ProfileStackBatch = new ProfileStackBatch();
    expect(
      leavesOutFrames(second, {
        frames: HANDLE_ORDER,
        retentionDate: new Date(clock + 90 * DAY),
      }),
    ).toBe(false);
    expect(second.size).toBe(1);
  });

  test("a batch writes once: a second write, or a sample after the first, writes nothing more", async () => {
    const batch: ProfileStackBatch = new ProfileStackBatch();

    leavesOutFrames(batch, keptFifteenDays(HANDLE_ORDER));
    batch.write();
    batch.write();

    expect(leavesOutFrames(batch, keptFifteenDays(MARSHAL))).toBe(false);
    expect(batch.size).toBe(0);
    batch.write();
    await ProfileStackStore.whenIdle();

    expect(submitted).toHaveLength(1);
    expect(submitted[0]!.rows).toHaveLength(1);
  });

  test("a batch of no new stack sends nothing", async () => {
    await ingest([]);
    await ingest([{ frames: [], retentionDate: new Date(clock + DAY) }]);

    expect(submitted).toHaveLength(0);
  });
});

describe("When a stack cannot be stored, its samples keep their frames", () => {
  test.each([
    { name: "ClickHouse refuses the write", how: "refuse" as Answer },
    { name: "the writer throws", how: "throw" as Answer },
  ])(
    "$name: nothing is thrown, and the stack is written again when next sampled",
    async ({ how }: { how: Answer }) => {
      answer = how;

      expect(await ingest([keptFifteenDays(HANDLE_ORDER)])).toEqual([false]);

      answer = "take";
      clock += PROFILE_STACK_SETTLE_TIME_MS;

      const batch: ProfileStackBatch = new ProfileStackBatch();
      expect(leavesOutFrames(batch, keptFifteenDays(HANDLE_ORDER))).toBe(false);
      expect(batch.size).toBe(1);
    },
  );

  test("a frame holds the hash's separator, so two stacks could hash alike: never stored", async () => {
    const bitset: Array<string> = [
      "std::operator|@/usr/include/c++/12/bitset:1500",
      "main@/app/src/main.cc:5",
    ];

    expect(await ingest([keptFifteenDays(bitset)])).toEqual([false]);
    clock += PROFILE_STACK_SETTLE_TIME_MS;
    expect(await ingest([keptFifteenDays(bitset)])).toEqual([false]);

    expect(submitted).toHaveLength(0);
  });

  test("a frame holds the separator and another stack joins to the same text: its samples keep their frames, though that stack is stored under their hash", async () => {
    // std::operator| of <bitset>, as ingest names its frames.
    const bitset: Array<string> = [
      "std::operator|@/usr/include/c++/12/bitset:1500",
      "main@/app/src/main.cc:5",
    ];
    /*
     * A frame whose function did not resolve, and its file's: the same
     * text joined, so the same hash.
     */
    const unresolved: Array<string> = [
      "std::operator",
      "@/usr/include/c++/12/bitset:1500",
      "main@/app/src/main.cc:5",
    ];

    expect(hashOf(unresolved)).toBe(hashOf(bitset));

    // The unresolved stack is stored, and settles.
    expect(await ingest([keptFifteenDays(unresolved)])).toEqual([false]);
    clock += PROFILE_STACK_SETTLE_TIME_MS;
    expect(await ingest([keptFifteenDays(unresolved)])).toEqual([true]);

    /*
     * A sample of <bitset>'s stack, under the same hash: read back without
     * its frames, it would be given the unresolved stack's three.
     */
    expect(await ingest([keptFifteenDays(bitset)])).toEqual([false]);
    expect(submitted).toHaveLength(1);
  });

  test("no frames, or no hash to read them back by: nothing to leave out", async () => {
    const leftOut: Array<boolean> = await ingest([
      { frames: [], retentionDate: new Date(clock + DAY) },
      { ...keptFifteenDays(HANDLE_ORDER), hash: "" },
    ]);

    expect(leftOut).toEqual([false, false]);
    expect(submitted).toHaveLength(0);
  });

  test(`more than ${MAX_PROFILE_STACK_WRITES_IN_FLIGHT} writes in flight: the next batch's stacks are not written`, async () => {
    answer = "hold";

    for (let job: number = 0; job < MAX_PROFILE_STACK_WRITES_IN_FLIGHT; job++) {
      const batch: ProfileStackBatch = new ProfileStackBatch();
      leavesOutFrames(batch, keptFifteenDays([`work${job}@/app/w.go:1`]));
      batch.write();
    }

    expect(submitted).toHaveLength(MAX_PROFILE_STACK_WRITES_IN_FLIGHT);

    const over: ProfileStackBatch = new ProfileStackBatch();
    expect(leavesOutFrames(over, keptFifteenDays(HANDLE_ORDER))).toBe(false);
    over.write();

    expect(submitted).toHaveLength(MAX_PROFILE_STACK_WRITES_IN_FLIGHT);

    for (const write of pending) {
      write.take();
    }
    pending = [];
    await ProfileStackStore.whenIdle();

    // Not claimed: the next job writes it.
    answer = "take";
    const next: ProfileStackBatch = new ProfileStackBatch();
    expect(leavesOutFrames(next, keptFifteenDays(HANDLE_ORDER))).toBe(false);
    expect(next.size).toBe(1);
  });

  test("a write ClickHouse refuses once it is on its way lets the stack go: the next job writes it again", async () => {
    answer = "hold";

    const first: ProfileStackBatch = new ProfileStackBatch();
    leavesOutFrames(first, keptFifteenDays(HANDLE_ORDER));
    first.write();

    pending[0]!.refuse(new Error("Code: 241. MEMORY_LIMIT_EXCEEDED"));
    pending = [];
    await ProfileStackStore.whenIdle();

    answer = "take";
    expect(await ingest([keptFifteenDays(HANDLE_ORDER)])).toEqual([false]);
    expect(submitted).toHaveLength(2);
  });
});
