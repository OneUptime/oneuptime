import ProjectSet from "../../../../Server/Utils/Telemetry/ProjectSet";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A SET OF PROJECTS, READ WITH ONE QUERY (#12281).
 *
 * What TelemetryIngestAttributionSettings asks which projects have budgets
 * with, and the telemetry loaders which projects have pipelines, drop
 * filters, scrub rules: read once for every project, used while the next
 * read runs, kept when a read fails - and, for a caller that must not take
 * "not known" for "none", null while nothing was ever read.
 */

const TTL_MS: number = 60_000;
const FAILED_READ_TTL_MS: number = 10_000;
const MAX_STALE_MS: number = 5_000;
const T0: number = 1_800_000_000_000;

interface Deferred {
  resolve: (value: Set<string>) => void;
  reject: (error: Error) => void;
}

let now: number;
let reads: number;
let answers: Array<() => Promise<Set<string>>>;
let failedReads: Array<string>;

function read(): Promise<Set<string>> {
  reads++;
  const answer: (() => Promise<Set<string>>) | undefined = answers.shift();

  if (!answer) {
    throw new Error("an unexpected read");
  }

  return answer();
}

function answer(...projectIds: Array<string>): () => Promise<Set<string>> {
  return (): Promise<Set<string>> => {
    return Promise.resolve(new Set<string>(projectIds));
  };
}

function failure(message: string): () => Promise<Set<string>> {
  return (): Promise<Set<string>> => {
    return Promise.reject(new Error(message));
  };
}

function held(deferred: Array<Deferred>): () => Promise<Set<string>> {
  return (): Promise<Set<string>> => {
    return new Promise<Set<string>>(
      (
        resolve: (value: Set<string>) => void,
        reject: (error: Error) => void,
      ) => {
        deferred.push({ resolve, reject });
      },
    );
  };
}

function projectSet(maxStaleMs?: number): ProjectSet {
  return new ProjectSet(
    "which projects have a thing",
    read,
    (what: string, err: unknown): void => {
      failedReads.push(`${what}: ${(err as Error).message}`);
    },
    TTL_MS,
    FAILED_READ_TTL_MS,
    maxStaleMs,
  );
}

function sorted(projects: Set<string> | null): Array<string> | null {
  return projects ? Array.from(projects).sort() : null;
}

async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 5; turn++) {
    await Promise.resolve();
  }
}

beforeEach(() => {
  now = T0;
  reads = 0;
  answers = [];
  failedReads = [];
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the first read", () => {
  test("is made once for every get that waits on it", async () => {
    const deferred: Array<Deferred> = [];
    answers.push(held(deferred));
    const projects: ProjectSet = projectSet();

    const gets: Array<Promise<Set<string> | null>> = Array.from(
      { length: 100 },
      (): Promise<Set<string> | null> => {
        return projects.getIfRead();
      },
    );

    expect(reads).toBe(1);
    deferred[0]!.resolve(new Set<string>(["a", "b"]));

    for (const projectIds of await Promise.all(gets)) {
      expect(sorted(projectIds)).toEqual(["a", "b"]);
    }

    expect(sorted(await projects.getIfRead())).toEqual(["a", "b"]);
    expect(reads).toBe(1);
  });

  test("that fails leaves the set not known - null - and get() answers none", async () => {
    answers.push(failure("database is down"));
    const projects: ProjectSet = projectSet();

    expect(await projects.getIfRead()).toBeNull();
    expect(Array.from(await projects.get())).toEqual([]);
    expect(failedReads).toEqual([
      "which projects have a thing: database is down",
    ]);

    // Not asked again until the failed read's few seconds are over.
    expect(await projects.getIfRead()).toBeNull();
    expect(reads).toBe(1);

    now = T0 + FAILED_READ_TTL_MS;
    answers.push(answer("a"));
    // What was known - nothing - while it is read again, then the read.
    expect(await projects.getIfRead()).toBeNull();
    await settle();
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    expect(reads).toBe(2);
  });
});

describe("once read", () => {
  test("it is used for its time, then while it is read again", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet();

    expect(sorted(await projects.getIfRead())).toEqual(["a"]);

    now = T0 + TTL_MS - 1;
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    expect(reads).toBe(1);

    const deferred: Array<Deferred> = [];
    answers.push(held(deferred));
    now = T0 + TTL_MS;

    // Past its time: what was read is answered, and the next read started once.
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    expect(reads).toBe(2);

    deferred[0]!.resolve(new Set<string>(["a", "b"]));
    await settle();
    expect(sorted(await projects.getIfRead())).toEqual(["a", "b"]);
  });

  test("a read that fails keeps what was read last, and is tried again a few seconds later", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet();
    await projects.getIfRead();

    answers.push(failure("timeout"));
    now = T0 + TTL_MS;
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    await settle();
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    expect(failedReads).toHaveLength(1);
    expect(reads).toBe(2);

    answers.push(answer("b"));
    now = T0 + TTL_MS + FAILED_READ_TTL_MS;
    await projects.getIfRead();
    await settle();
    expect(sorted(await projects.getIfRead())).toEqual(["b"]);
    expect(reads).toBe(3);
  });

  test("forget() makes the next get wait for a read, and a read in flight stores nothing", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet();
    await projects.getIfRead();

    const stale: Array<Deferred> = [];
    answers.push(held(stale));
    now = T0 + TTL_MS;
    await projects.getIfRead();
    expect(reads).toBe(2);

    projects.forget();
    answers.push(answer("c"));
    expect(sorted(await projects.getIfRead())).toEqual(["c"]);

    // The read that started before forget() ends: what it found is not kept.
    stale[0]!.resolve(new Set<string>(["stale"]));
    await settle();
    expect(sorted(await projects.getIfRead())).toEqual(["c"]);
  });
});

describe("with a bound on how stale a set may be", () => {
  test("a set past its time by more than the bound is not used: the get waits for the read", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet(MAX_STALE_MS);
    await projects.getIfRead();

    // Within the bound: used while it is read again.
    const deferred: Array<Deferred> = [];
    answers.push(held(deferred));
    now = T0 + TTL_MS + MAX_STALE_MS;
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    deferred[0]!.resolve(new Set<string>(["a", "b"]));
    await settle();

    // Past it - that read's time, and the bound - an idle server's first batch waits for a fresh read.
    const later: Array<Deferred> = [];
    answers.push(held(later));
    now = T0 + TTL_MS + MAX_STALE_MS + TTL_MS + MAX_STALE_MS + 1;
    let answered: Set<string> | null | undefined = undefined;
    const waiting: Promise<void> = projects
      .getIfRead()
      .then((projectIds: Set<string> | null) => {
        answered = projectIds;
      });
    await settle();
    expect(answered).toBeUndefined();

    later[0]!.resolve(new Set<string>(["c"]));
    await waiting;
    expect(sorted(answered as unknown as Set<string>)).toEqual(["c"]);
  });

  test("past the bound, a read that fails still answers what was read last", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet(MAX_STALE_MS);
    await projects.getIfRead();

    answers.push(failure("timeout"));
    now = T0 + TTL_MS + MAX_STALE_MS + 1;
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
  });

  test("without one, a set is used however long past its time while it is read again", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet();
    await projects.getIfRead();

    answers.push(held([]));
    now = T0 + 100 * TTL_MS;
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
  });
});

describe("clear()", () => {
  test("forgets what was read last too", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet();
    await projects.getIfRead();

    projects.clear();
    answers.push(failure("down"));
    expect(await projects.getIfRead()).toBeNull();
  });
});

/*
 * Under a version (#12534): what the telemetry loaders pass when they know
 * where their kind stands - read again when the version moves, kept while
 * it holds for up to the versioned TTL, a failed read kept its few seconds.
 */
describe("under a version", () => {
  const VERSIONED_TTL_MS: number = 10 * 60_000;

  function versionedSet(): ProjectSet {
    return new ProjectSet(
      "which projects have a thing",
      read,
      (what: string, err: unknown): void => {
        failedReads.push(`${what}: ${(err as Error).message}`);
      },
      TTL_MS,
      FAILED_READ_TTL_MS,
      MAX_STALE_MS,
      VERSIONED_TTL_MS,
    );
  }

  test("a set read under a version is used while it holds, with no read, up to the versioned TTL", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = versionedSet();

    expect(sorted(await projects.getIfRead("v1"))).toEqual(["a"]);

    // Long past the TTL without a version: still no read.
    now = T0 + VERSIONED_TTL_MS - 1;
    expect(sorted(await projects.getIfRead("v1"))).toEqual(["a"]);
    expect(reads).toBe(1);

    // The versioned TTL over: the get waits for a read.
    answers.push(answer("a", "b"));
    now = T0 + VERSIONED_TTL_MS;
    expect(sorted(await projects.getIfRead("v1"))).toEqual(["a", "b"]);
    expect(reads).toBe(2);
  });

  test("a version that moved: the get waits for a read, once for every get that asks under it", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = versionedSet();
    await projects.getIfRead("v1");

    const deferred: Array<Deferred> = [];
    answers.push(held(deferred));

    let answered: number = 0;
    const gets: Array<Promise<Set<string> | null>> = Array.from(
      { length: 50 },
      (): Promise<Set<string> | null> => {
        return projects
          .getIfRead("v2")
          .then((projectIds: Set<string> | null) => {
            answered++;
            return projectIds;
          });
      },
    );

    await settle();
    // Nothing is answered from the set of the version before.
    expect(answered).toBe(0);
    expect(reads).toBe(2);

    deferred[0]!.resolve(new Set<string>(["a", "new"]));

    for (const projectIds of await Promise.all(gets)) {
      expect(sorted(projectIds)).toEqual(["a", "new"]);
    }

    expect(sorted(await projects.getIfRead("v2"))).toEqual(["a", "new"]);
    expect(reads).toBe(2);
  });

  test("a read under a version that has moved on stores nothing over the newer read", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = versionedSet();
    await projects.getIfRead("v1");

    const older: Array<Deferred> = [];
    answers.push(held(older));
    const olderGet: Promise<Set<string> | null> = projects.getIfRead("v2");

    answers.push(answer("newest"));
    expect(sorted(await projects.getIfRead("v3"))).toEqual(["newest"]);

    older[0]!.resolve(new Set<string>(["stale"]));
    expect(sorted(await olderGet)).toEqual(["stale"]);

    expect(sorted(await projects.getIfRead("v3"))).toEqual(["newest"]);
    expect(reads).toBe(3);
  });

  test("a read that fails keeps what was read last for its few seconds under any version, then is read again", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = versionedSet();
    await projects.getIfRead("v1");

    answers.push(failure("database is down"));
    expect(sorted(await projects.getIfRead("v2"))).toEqual(["a"]);
    expect(failedReads).toEqual([
      "which projects have a thing: database is down",
    ]);

    // Not asked again by every batch while it fails.
    now = T0 + FAILED_READ_TTL_MS - 1;
    expect(sorted(await projects.getIfRead("v3"))).toEqual(["a"]);
    expect(reads).toBe(2);

    answers.push(answer("a", "b"));
    now = T0 + FAILED_READ_TTL_MS;
    expect(sorted(await projects.getIfRead("v3"))).toEqual(["a", "b"]);
    expect(reads).toBe(3);
  });

  test("never read and the read fails: not known, as without a version", async () => {
    answers.push(failure("database is down"));
    const projects: ProjectSet = versionedSet();

    expect(await projects.getIfRead("v1")).toBeNull();
    expect(Array.from(await projects.get("v1"))).toEqual([]);
  });

  test("asked without a version, a set read under one is used its TTL as before, then read again", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = versionedSet();
    await projects.getIfRead("v1");

    now = T0 + TTL_MS - 1;
    expect(sorted(await projects.getIfRead())).toEqual(["a"]);
    expect(reads).toBe(1);

    // Past its time by more than the bound: the get waits for the read.
    answers.push(answer("b"));
    now = T0 + TTL_MS + MAX_STALE_MS + 1;
    expect(sorted(await projects.getIfRead())).toEqual(["b"]);
    expect(reads).toBe(2);
  });

  test("a set read without a version is read again once one is known", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = versionedSet();
    await projects.getIfRead();

    answers.push(answer("a", "b"));
    expect(sorted(await projects.getIfRead("v1"))).toEqual(["a", "b"]);
    expect(reads).toBe(2);
  });

  test("forget() makes the next get under a version wait for a read too", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = versionedSet();
    await projects.getIfRead("v1");

    projects.forget();
    answers.push(answer("b"));
    expect(sorted(await projects.getIfRead("v1"))).toEqual(["b"]);
  });

  test("without a versioned TTL given, a set under a version is kept the TTL", async () => {
    answers.push(answer("a"));
    const projects: ProjectSet = projectSet(MAX_STALE_MS);
    await projects.getIfRead("v1");

    now = T0 + TTL_MS - 1;
    expect(sorted(await projects.getIfRead("v1"))).toEqual(["a"]);

    answers.push(answer("b"));
    now = T0 + TTL_MS;
    expect(sorted(await projects.getIfRead("v1"))).toEqual(["b"]);
  });
});
