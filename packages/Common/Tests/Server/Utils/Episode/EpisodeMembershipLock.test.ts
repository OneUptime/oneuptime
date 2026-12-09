import Semaphore, {
  SemaphoreMutex,
} from "../../../../Server/Infrastructure/Semaphore";
import EpisodeMembershipLock, {
  EPISODE_MEMBERSHIP_LOCK_ACQUIRE_TIMEOUT_MS,
  EPISODE_MEMBERSHIP_LOCK_TIMEOUT_MS,
  EpisodeMembershipLockKind,
  EpisodeOpenState,
  getEpisodeOpenState,
} from "../../../../Server/Utils/Episode/EpisodeMembershipLock";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * THE EPISODE MEMBERSHIP LOCK (#13294): the grouping engine holds it while
 * it reopens an episode and adds a new member to it, and the episode jobs
 * hold it while they check an episode again and resolve it. These pin:
 *
 *   - the work runs holding the episode's lock, of its kind's namespace,
 *     and the lock is given back however the work ends;
 *   - without Valkey, or when the lock cannot be had, the work still runs;
 *   - a failed give-back neither hides the work's error nor fails it;
 *   - getEpisodeOpenState reads an episode as open, resolved or gone.
 */

const EPISODE_ID: ObjectID = new ObjectID(
  "0193c0de-5a7e-4abc-8def-0000000000e1",
);

const MUTEX: SemaphoreMutex = { key: "held" } as unknown as SemaphoreMutex;

let lockSpy: SpyInstance<typeof Semaphore.lock>;
let releaseSpy: SpyInstance<typeof Semaphore.release>;
let events: Array<string>;

beforeEach(() => {
  events = [];
  lockSpy = jest
    .spyOn(Semaphore, "lock")
    .mockImplementation(async (): Promise<SemaphoreMutex> => {
      events.push("lock");
      return MUTEX;
    });
  releaseSpy = jest
    .spyOn(Semaphore, "release")
    .mockImplementation(async (): Promise<void> => {
      events.push("release");
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("EpisodeMembershipLock.run", () => {
  test("runs the work between taking the episode's lock and giving it back, and returns what it returns", async () => {
    const result: string = await EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Incident,
      episodeId: EPISODE_ID,
      work: async (): Promise<string> => {
        events.push("work");
        return "done";
      },
    });

    expect(result).toBe("done");
    expect(events).toEqual(["lock", "work", "release"]);
    expect(releaseSpy).toHaveBeenCalledWith(MUTEX);
  });

  test("locks the episode by its id, in its kind's namespace, waiting long enough for a reopen or a resolve", async () => {
    await EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Alert,
      episodeId: EPISODE_ID,
      work: async (): Promise<void> => {},
    });

    const options: Parameters<typeof Semaphore.lock>[0] =
      lockSpy.mock.calls[0]![0];

    expect(options.key).toBe(EPISODE_ID.toString());
    expect(options.namespace).toBe("AlertEpisode.membership");
    expect(options.acquireTimeout).toBe(
      EPISODE_MEMBERSHIP_LOCK_ACQUIRE_TIMEOUT_MS,
    );
    expect(options.lockTimeout).toBe(EPISODE_MEMBERSHIP_LOCK_TIMEOUT_MS);
    // A lock lost to a Valkey restart is logged, never an unhandled rejection.
    expect(typeof options.onLockLost).toBe("function");
    options.onLockLost!(new Error("gone"));
    expect(logger.error).toHaveBeenCalled();
  });

  test("an incident episode and an alert episode never share a lock, nor the state change lock", () => {
    const incident: string = EpisodeMembershipLock.getNamespace(
      EpisodeMembershipLockKind.Incident,
    );
    const alert: string = EpisodeMembershipLock.getNamespace(
      EpisodeMembershipLockKind.Alert,
    );

    expect(incident).toBe("IncidentEpisode.membership");
    expect(alert).toBe("AlertEpisode.membership");
    expect(incident).not.toBe(alert);
    // The reopen and the resolve take these inside this one: never the same.
    expect(incident).not.toBe("IncidentEpisodeStateTimeline.create");
    expect(alert).not.toBe("AlertEpisodeStateTimeline.create");
  });

  test("gives the lock back when the work throws, and throws what it threw", async () => {
    await expect(
      EpisodeMembershipLock.run({
        kind: EpisodeMembershipLockKind.Incident,
        episodeId: EPISODE_ID,
        work: async (): Promise<void> => {
          events.push("work");
          throw new Error("resolve failed");
        },
      }),
    ).rejects.toThrow("resolve failed");

    expect(events).toEqual(["lock", "work", "release"]);
  });

  test("without Valkey, or when the lock cannot be had in time, the work goes ahead without it", async () => {
    lockSpy.mockRejectedValue(new Error("Redis client is not connected"));

    const result: number = await EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Incident,
      episodeId: EPISODE_ID,
      work: async (): Promise<number> => {
        events.push("work");
        return 7;
      },
    });

    expect(result).toBe(7);
    expect(events).toEqual(["work"]);
    expect(releaseSpy).not.toHaveBeenCalled();
    expect(logger.error).toHaveBeenCalled();
  });

  test("a give-back that fails neither fails the work nor hides its error", async () => {
    releaseSpy.mockRejectedValue(new Error("Valkey went away"));

    await expect(
      EpisodeMembershipLock.run({
        kind: EpisodeMembershipLockKind.Incident,
        episodeId: EPISODE_ID,
        work: async (): Promise<string> => {
          return "saved";
        },
      }),
    ).resolves.toBe("saved");

    await expect(
      EpisodeMembershipLock.run({
        kind: EpisodeMembershipLockKind.Incident,
        episodeId: EPISODE_ID,
        work: async (): Promise<void> => {
          throw new Error("the work's own error");
        },
      }),
    ).rejects.toThrow("the work's own error");
  });

  test("two holders of one episode's lock run one after the other, never together", async () => {
    // A lock that really excludes: the second waits for the first's give-back.
    let held: Promise<void> = Promise.resolve();
    lockSpy.mockImplementation(async (): Promise<SemaphoreMutex> => {
      const before: Promise<void> = held;
      let giveBack: () => void = () => {};
      held = new Promise<void>((resolve: () => void) => {
        giveBack = resolve;
      });
      await before;
      return { giveBack } as unknown as SemaphoreMutex;
    });
    releaseSpy.mockImplementation(
      async (mutex: SemaphoreMutex): Promise<void> => {
        (mutex as unknown as { giveBack: () => void }).giveBack();
      },
    );

    let releaseFirst: () => void = () => {};
    const firstMayEnd: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        releaseFirst = resolve;
      },
    );

    const first: Promise<void> = EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Incident,
      episodeId: EPISODE_ID,
      work: async (): Promise<void> => {
        events.push("first:start");
        await firstMayEnd;
        events.push("first:end");
      },
    });

    const second: Promise<void> = EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Incident,
      episodeId: EPISODE_ID,
      work: async (): Promise<void> => {
        events.push("second");
      },
    });

    // Let the second try for the lock while the first holds it.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
    expect(events).toEqual(["first:start"]);

    releaseFirst();
    await Promise.all([first, second]);

    expect(events).toEqual(["first:start", "first:end", "second"]);
  });
});

describe("getEpisodeOpenState", () => {
  test("an episode with no resolvedAt is open", () => {
    expect(getEpisodeOpenState({ resolvedAt: null })).toBe(
      EpisodeOpenState.Open,
    );
    expect(getEpisodeOpenState({})).toBe(EpisodeOpenState.Open);
  });

  test("an episode with a resolvedAt is resolved", () => {
    expect(getEpisodeOpenState({ resolvedAt: new Date() })).toBe(
      EpisodeOpenState.Resolved,
    );
  });

  test("an episode not found is missing", () => {
    expect(getEpisodeOpenState(null)).toBe(EpisodeOpenState.Missing);
    expect(getEpisodeOpenState(undefined)).toBe(EpisodeOpenState.Missing);
  });
});
