import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import ProfileStackService, {
  ProfileStackEntry,
  ProfileStackService as ProfileStackServiceClass,
} from "../../Services/ProfileStackService";
import logger from "../Logger";
import TelemetryFanInWriter, {
  FanInSubmitResult,
} from "../Telemetry/TelemetryFanInWriter";

/*
 * INGEST'S HALF OF STORING EACH PROFILE STACK ONCE (#12234).
 *
 * A sample row of ProfileSampleItemV3 carried its stack's frames, 93% of
 * its bytes, though its stack's hash already names them. Now a stack's
 * frames are stored once a project, in ProfileStackV1
 * (Models/AnalyticsModels/ProfileStack), and a sample is written without
 * them - but only once this process knows they are there to be read:
 *
 *   - this process wrote the stack, and ClickHouse took the write: the
 *     fan-in writer's ack (TelemetryFanInWriter), the same ack a job waits
 *     for before its samples count as stored;
 *   - for at least as long as the sample may be on disk: the stack's row is
 *     kept until ProfileStackService.getStoredUntil of the samples it was
 *     written for, and a sample kept longer has it written again;
 *   - PROFILE_STACK_SETTLE_TIME_MS ago, so the row has reached every
 *     replica, however it travelled, before a sample that needs it can.
 *
 * Until then a sample keeps its frames, as every sample written before
 * #12234 does, and the reads take them from it. So whatever happens here -
 * a write ClickHouse refuses, a write never sent because too many are in
 * flight, a process that restarts and forgets - a sample is only ever
 * written with its frames or with its stack stored, and nothing here can
 * fail or hold up the job: a write runs on its own, is never awaited by the
 * job, and only logs when it fails. A stack is written once a process a
 * week or so, its samples' frames left out in between.
 *
 * IN TWO RELEASES. Leaving a sample's frames out is gated, by
 * PROFILE_SAMPLES_LEAVE_OUT_FRAMES, and the gate is off in the release
 * that adds ProfileStackV1: that release keeps the frames on every sample,
 * and stores the stacks and writes their hashes as above. The release
 * before it reads no stored stack, so a sample written without its frames
 * would have none there, should an install be rolled back to it. Flame
 * graphs, function lists, focuses and the pprof export would lose its
 * stack, and Profiles monitors' stack shares would stop matching it, until
 * it aged out. The release after turns the gate on (#12728), when every
 * release it may be rolled back to reads the stored stacks.
 */

/*
 * Whether a sample whose stack is stored is written without its frames:
 * the gate above. Off in this release - see "IN TWO RELEASES".
 */
export const PROFILE_SAMPLES_LEAVE_OUT_FRAMES: boolean = false;

/*
 * How long after ClickHouse took this process's write of a stack its
 * samples leave their frames out: time for the row to reach every replica
 * (a Distributed table's queue, then replication), well past how long
 * either takes on a healthy cluster.
 */
export const PROFILE_STACK_SETTLE_TIME_MS: number = 10 * 60 * 1000;

// The most stacks this process remembers storing.
export const MAX_REMEMBERED_PROFILE_STACKS: number = 100_000;

/*
 * The most writes in flight in this process at once: past it, a batch's
 * stacks are not written, and their samples keep their frames, so a
 * ClickHouse slow to take writes never piles memory up behind them.
 */
export const MAX_PROFILE_STACK_WRITES_IN_FLIGHT: number = 64;

// What a stack's hash joins its frames with (OtelProfilesIngestService).
export const PROFILE_STACK_FRAME_SEPARATOR: string = "|";

// A stack this process stored: until when, and from when its samples leave their frames out.
interface StoredProfileStack {
  storedUntilMs: number;
  framesLeftOutFromMs: number;
}

// A stack a batch writes, and until when, as it was claimed.
interface ProfileStackClaim {
  key: string;
  storedUntilMs: number;
}

const storedStacks: InMemoryTTLCache<StoredProfileStack> =
  new InMemoryTTLCache<StoredProfileStack>(MAX_REMEMBERED_PROFILE_STACKS);

/*
 * The stacks being written and until when, so a stack many samples name is
 * written once, not once a sample, while its write is on its way.
 */
const stacksBeingWritten: Map<string, number> = new Map<string, number>();

const inFlight: Set<Promise<void>> = new Set<Promise<void>>();

function stackKey(projectId: string, stacktraceHash: string): string {
  return `${projectId}:${stacktraceHash}`;
}

/*
 * Whether each frames array a sample hands in may be stored (isStorable),
 * worked out once an array: ingest hands every sample of a stack the same
 * one.
 */
const storableFrames: WeakMap<ReadonlyArray<string>, boolean> = new WeakMap<
  ReadonlyArray<string>,
  boolean
>();

/*
 * Whether a stack's frames may be stored once and read back by its hash:
 * not when a frame holds the "|" its hash joins the frames with (C++'s
 * operator|, say), since two such stacks could join to the same text and
 * be read back as each other. Such a stack's samples keep their frames -
 * even when the other stack is stored under their hash.
 */
function isStorable(frames: ReadonlyArray<string>): boolean {
  let storable: boolean | undefined = storableFrames.get(frames);

  if (storable === undefined) {
    storable = frames.every((frame: string): boolean => {
      return !frame.includes(PROFILE_STACK_FRAME_SEPARATOR);
    });
    storableFrames.set(frames, storable);
  }

  return storable;
}

function releaseClaims(claims: ReadonlyArray<ProfileStackClaim>): void {
  for (const claim of claims) {
    if (stacksBeingWritten.get(claim.key) === claim.storedUntilMs) {
      stacksBeingWritten.delete(claim.key);
    }
  }
}

// The claims' stacks are stored: their samples may leave their frames out once settled.
function rememberClaims(claims: ReadonlyArray<ProfileStackClaim>): void {
  const takenAt: number = OneUptimeDate.getCurrentDate().getTime();
  const settledAt: number = takenAt + PROFILE_STACK_SETTLE_TIME_MS;

  for (const claim of claims) {
    const stored: StoredProfileStack | undefined = storedStacks.get(claim.key);
    const storedUntilMs: number = Math.max(
      stored?.storedUntilMs ?? 0,
      claim.storedUntilMs,
    );

    if (storedUntilMs <= takenAt) {
      continue;
    }

    storedStacks.set(
      claim.key,
      {
        storedUntilMs,
        /*
         * A stack written again for longer goes on leaving its samples'
         * frames out when its row already there is kept until this row has
         * settled: a read finds that row until then, and this one after.
         */
        framesLeftOutFromMs:
          stored && stored.storedUntilMs >= settledAt
            ? stored.framesLeftOutFromMs
            : settledAt,
      },
      storedUntilMs - takenAt,
    );
  }

  releaseClaims(claims);
}

/*
 * The stacks one ingest job's samples name: which of them a sample may be
 * written without, and the ones to store.
 */
export class ProfileStackBatch {
  private readonly stacksByProject: Map<string, Array<ProfileStackEntry>> =
    new Map<string, Array<ProfileStackEntry>>();
  private claims: Array<ProfileStackClaim> = [];
  private wasWritten: boolean = false;
  // Whether a stored stack's samples leave their frames out (the gate).
  private readonly isLeavingOutFrames: boolean;

  /*
   * `leavesOutFrames` is the gate for this batch, the release's own
   * (ProfileStackStore.isLeavingOutFrames) unless it is given: the tests
   * of the release that turns it on run with it on.
   */
  public constructor(options?: { leavesOutFrames?: boolean | undefined }) {
    this.isLeavingOutFrames =
      options?.leavesOutFrames ?? ProfileStackStore.isLeavingOutFrames();
  }

  /*
   * Whether a sample of this stack, kept until `retentionDate`, may be
   * written without its frames: never while the gate is off, as in this
   * release (PROFILE_SAMPLES_LEAVE_OUT_FRAMES). Whether or not it may, the
   * stack is stored with this batch, unless it is stored already, or a
   * write of it for as long is on its way.
   */
  public leavesOutFrames(data: {
    projectId: string;
    stacktraceHash: string;
    frames: ReadonlyArray<string>;
    retentionDate: Date;
    now: Date;
  }): boolean {
    /*
     * No frames, nothing to leave out; no hash, nothing to read them back
     * by; a frame holding the separator, no hash that names this stack
     * alone: another stack stored under it would be read back for it.
     */
    if (
      data.frames.length === 0 ||
      !data.stacktraceHash ||
      !isStorable(data.frames)
    ) {
      return false;
    }

    const key: string = stackKey(data.projectId, data.stacktraceHash);
    const storedUntil: Date = ProfileStackServiceClass.getStoredUntil(
      data.retentionDate,
    );
    const stored: StoredProfileStack | undefined = storedStacks.get(key);

    if (stored && stored.storedUntilMs >= storedUntil.getTime()) {
      return (
        this.isLeavingOutFrames &&
        data.now.getTime() >= stored.framesLeftOutFromMs
      );
    }

    if (this.wasWritten) {
      return false;
    }

    const beingWrittenUntil: number | undefined = stacksBeingWritten.get(key);

    if (
      beingWrittenUntil === undefined ||
      beingWrittenUntil < storedUntil.getTime()
    ) {
      stacksBeingWritten.set(key, storedUntil.getTime());
      this.claims.push({ key, storedUntilMs: storedUntil.getTime() });

      let stacks: Array<ProfileStackEntry> | undefined =
        this.stacksByProject.get(data.projectId);

      if (!stacks) {
        stacks = [];
        this.stacksByProject.set(data.projectId, stacks);
      }

      stacks.push({
        stacktraceHash: data.stacktraceHash,
        frames: [...data.frames],
        storedUntil,
      });
    }

    return false;
  }

  // How many stacks the batch stores.
  public get size(): number {
    return this.claims.length;
  }

  /*
   * Hands the batch's stacks to be stored: call it once the job's samples
   * are built, whether or not the job then succeeds. Never throws and never
   * waits - the write runs on its own (ProfileStackStore.whenIdle waits for
   * it).
   */
  public write(): void {
    if (this.wasWritten) {
      return;
    }

    this.wasWritten = true;

    const claims: Array<ProfileStackClaim> = this.claims;
    this.claims = [];

    ProfileStackStore.write({
      stacksByProject: this.stacksByProject,
      claims,
    });
  }
}

export default class ProfileStackStore {
  /*
   * Whether a stored stack's samples leave their frames out in this
   * release: PROFILE_SAMPLES_LEAVE_OUT_FRAMES. A function, so a test can
   * turn it on for the ingest it runs.
   */
  public static isLeavingOutFrames(): boolean {
    return PROFILE_SAMPLES_LEAVE_OUT_FRAMES;
  }

  // A batch's write, run on its own: see ProfileStackBatch.write.
  public static write(data: {
    stacksByProject: Map<string, Array<ProfileStackEntry>>;
    claims: Array<ProfileStackClaim>;
  }): void {
    try {
      if (data.claims.length === 0) {
        return;
      }

      if (inFlight.size >= MAX_PROFILE_STACK_WRITES_IN_FLIGHT) {
        releaseClaims(data.claims);
        logger.debug(
          `ProfileStackStore: ${data.claims.length} profile stack(s) not stored; ${MAX_PROFILE_STACK_WRITES_IN_FLIGHT} writes are already in flight, so their samples keep their frames.`,
        );
        return;
      }

      const rows: Array<JSONObject> = [];

      for (const [projectId, stacks] of data.stacksByProject) {
        rows.push(...ProfileStackServiceClass.toRows({ projectId, stacks }));
      }

      const writing: Promise<void> = this.insert({
        rows,
        claims: data.claims,
      });

      inFlight.add(writing);

      // insert() catches its own failures; this only lets go of the write.
      writing
        .finally((): void => {
          inFlight.delete(writing);
        })
        .catch((): void => {
          inFlight.delete(writing);
        });
    } catch (error) {
      releaseClaims(data.claims);
      logger.error(
        "ProfileStackStore: could not store a batch's profile stacks; their samples keep their frames.",
      );
      logger.error(error);
    }
  }

  private static async insert(data: {
    rows: Array<JSONObject>;
    claims: Array<ProfileStackClaim>;
  }): Promise<void> {
    try {
      const submission: FanInSubmitResult = await TelemetryFanInWriter.submit(
        ProfileStackService,
        data.rows,
        {
          /*
           * Acked once ClickHouse has written the rows, whatever
           * TELEMETRY_WAIT_FOR_ASYNC_INSERT says: an ack is what lets a
           * sample leave its frames out.
           */
          clickhouseSettings: { wait_for_async_insert: 1 },
          /*
           * Never held while ClickHouse refuses it (HOLD, DON'T DROP): the
           * samples keep their frames instead, and the stack is written
           * again when next sampled.
           */
          mayBeHeld: false,
        },
      );

      await submission.flushed;

      rememberClaims(data.claims);
    } catch (error) {
      releaseClaims(data.claims);
      logger.warn(
        `ProfileStackStore: ClickHouse did not take ${data.rows.length} profile stack(s); their samples keep their frames, and each stack is stored again when next sampled.`,
      );
      logger.warn(error);
    }
  }

  // Waits for every write in flight to settle (the tests).
  public static async whenIdle(): Promise<void> {
    while (inFlight.size > 0) {
      await Promise.allSettled(Array.from(inFlight));
    }
  }

  // Forget every stack stored and being stored, so a test starts from nothing.
  public static forget(): void {
    storedStacks.clear();
    stacksBeingWritten.clear();
  }
}
