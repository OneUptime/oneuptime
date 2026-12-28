import { QueryClient, type Query } from "@tanstack/react-query";
import {
  persistQueryClientRestore,
  persistQueryClientSubscribe,
} from "@tanstack/react-query-persist-client";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  SNAPSHOT_BUDGET_CHARACTERS,
  SNAPSHOT_REWRITE_AFTER_MS,
  createQueryCacheSnapshot,
  isResponderQuery,
  type QueryCacheSnapshot,
  type SnapshotStorage,
} from "./queryCacheSnapshot";
import { shouldDehydratePersistedQuery } from "./queryClient";

/*
 * The query cache's copy on the phone lets a phone with no signal show what
 * it showed, after the app was closed. It was the whole cache, made into one
 * string on the JavaScript thread and written as one value at most once a
 * second whenever any query changed - the badge's timer getting the same
 * counts back included - and on Android a value past 2 MB cannot be read
 * back at all.
 */

const KEY: string = "query-cache-test";
const THROTTLE_MS: number = 5;

interface FakeStorage extends SnapshotStorage {
  values: Map<string, string>;
  setItem: jest.Mock;
  removeItem: jest.Mock;
}

function fakeStorage(): FakeStorage {
  const values: Map<string, string> = new Map<string, string>();

  return {
    values: values,
    getItem: jest.fn(async (key: string): Promise<string | null> => {
      return values.get(key) ?? null;
    }),
    setItem: jest.fn(async (key: string, value: string): Promise<void> => {
      values.set(key, value);
    }),
    removeItem: jest.fn(async (key: string): Promise<void> => {
      values.delete(key);
    }),
  };
}

const DEHYDRATE_OPTIONS: {
  shouldDehydrateQuery: (query: Query) => boolean;
} = {
  shouldDehydrateQuery: shouldDehydratePersistedQuery,
};

// Long enough for the throttled write to have happened, if it is going to.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, THROTTLE_MS * 10);
  });
}

function incidentList(projectId: string, size: number): unknown {
  return {
    count: size,
    data: Array.from({ length: size }, (_: unknown, index: number) => {
      return {
        _id: `${projectId}-incident-${index}`,
        title: `Checkout is down in region ${index}`,
        description: "x".repeat(400),
        currentIncidentState: { _id: "state-open", name: "Created" },
      };
    }),
  };
}

let storage: FakeStorage;
let snapshot: QueryCacheSnapshot;
let client: QueryClient;
let unsubscribe: (() => void) | null;

function subscribe(): void {
  unsubscribe = persistQueryClientSubscribe({
    queryClient: client,
    persister: snapshot.persister,
    dehydrateOptions: DEHYDRATE_OPTIONS,
  });
}

interface StoredCopy {
  timestamp: number;
  clientState: {
    queries: Array<{ queryKey: unknown[]; state: { data?: unknown } }>;
  };
}

function storedCopy(): StoredCopy {
  const value: string | undefined = storage.values.get(KEY);
  expect(value).toBeDefined();
  return JSON.parse(value!);
}

beforeEach(() => {
  storage = fakeStorage();
  snapshot = createQueryCacheSnapshot({
    storage: storage,
    key: KEY,
    throttleTime: THROTTLE_MS,
  });
  client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Infinity } },
  });
  unsubscribe = null;
});

afterEach(() => {
  unsubscribe?.();
  client.clear();
  jest.restoreAllMocks();
});

describe("What a responder works from goes into the copy first", () => {
  test("on-call, incidents, alerts, their episodes and security cases are a responder's; monitors and the rest are not", () => {
    for (const key of [
      ["oncall", "my-pages", "proj-1", 25],
      ["on-call-pass-on", "proj-1", "incident", "inc-1"],
      ["incidents", "proj-1"],
      ["incident", "proj-1", "inc-1"],
      ["incident-feed", "proj-1", "inc-1"],
      ["incident-episodes", "unresolved-count", "proj-1"],
      ["alerts", "unresolved-count", "proj-1"],
      ["alert-states", "proj-1"],
      ["security-case", "proj-1", "case-1"],
      ["security-cases-open-count", "proj-1", "s1"],
    ]) {
      expect(isResponderQuery(key)).toBe(true);
    }

    for (const key of [
      ["monitors", "proj-1"],
      ["monitor", "proj-1", "mon-1"],
      ["scheduled-maintenances", "proj-1"],
      ["record-owners", "incidents", "proj-1", "inc-1"],
      ["project-users", "proj-1"],
      ["incidentsx"],
      [42],
    ]) {
      expect(isResponderQuery(key)).toBe(false);
    }
  });
});

describe("A large cache", () => {
  test("is kept to under 1 MB: what a responder works from first, newest first", async () => {
    /*
     * About 3 MB of cache: 120 monitor lists fetched last, and 120 incident
     * lists before them.
     */
    for (let index: number = 0; index < 120; index++) {
      client.setQueryData(
        ["incidents", `proj-${index}`],
        incidentList(`proj-${index}`, 25),
        { updatedAt: 1_000 + index },
      );
    }
    for (let index: number = 0; index < 120; index++) {
      client.setQueryData(
        ["monitors", `proj-${index}`],
        incidentList(`mon-${index}`, 25),
        { updatedAt: 1_000_000 + index },
      );
    }
    subscribe();
    client.setQueryData(
      ["oncall", "my-pages", "proj-1", 25],
      [{ _id: "page-1", title: "Checkout is down" }],
    );
    await settle();

    const value: string = storage.values.get(KEY)!;
    expect(value.length).toBeLessThanOrEqual(SNAPSHOT_BUDGET_CHARACTERS);
    expect(value.length).toBeLessThan(1024 * 1024);

    const kept: Array<unknown[]> = storedCopy().clientState.queries.map(
      (query: { queryKey: unknown[] }) => {
        return query.queryKey;
      },
    );

    // The page that woke its owner, and the newest incident lists.
    expect(kept).toContainEqual(["oncall", "my-pages", "proj-1", 25]);
    expect(kept).toContainEqual(["incidents", "proj-119"]);
    // No monitors while incidents are left out; the oldest incidents are left out.
    expect(kept).not.toContainEqual(["incidents", "proj-0"]);
    expect(
      kept.some((key: unknown[]) => {
        return key[0] === "monitors";
      }),
    ).toBe(false);
  });

  test("a query bigger than the whole copy is left out, and the rest still fit", async () => {
    snapshot = createQueryCacheSnapshot({
      storage: storage,
      key: KEY,
      throttleTime: THROTTLE_MS,
      budgetCharacters: 20_000,
    });
    client.setQueryData(["incidents", "proj-huge"], incidentList("huge", 200), {
      updatedAt: 2_000,
    });
    client.setQueryData(["incidents", "proj-small"], incidentList("small", 2), {
      updatedAt: 1_000,
    });
    subscribe();
    client.setQueryData(["alerts", "unresolved-count", "proj-1"], {
      count: 3,
    });
    await settle();

    const kept: Array<unknown[]> = storedCopy().clientState.queries.map(
      (query: { queryKey: unknown[] }) => {
        return query.queryKey;
      },
    );
    expect(kept).toContainEqual(["incidents", "proj-small"]);
    expect(kept).toContainEqual(["alerts", "unresolved-count", "proj-1"]);
    expect(kept).not.toContainEqual(["incidents", "proj-huge"]);
  });
});

describe("Writing only what changed", () => {
  test("a badge refetch that brings the same counts back writes nothing", async () => {
    const countFn: jest.Mock = jest.fn(async () => {
      return { data: [], count: 3 };
    });
    subscribe();

    await client.fetchQuery({
      queryKey: ["incidents", "unresolved-count", "proj-1"],
      queryFn: countFn,
    });
    await settle();
    const writes: number = storage.setItem.mock.calls.length;
    expect(storedCopy().clientState.queries).toHaveLength(1);

    // The badge's timer: the same counts, in a new object.
    await client.refetchQueries({
      queryKey: ["incidents", "unresolved-count", "proj-1"],
    });
    await settle();

    expect(countFn).toHaveBeenCalledTimes(2);
    expect(storage.setItem).toHaveBeenCalledTimes(writes);
  });

  test("a count that changed is written", async () => {
    subscribe();
    client.setQueryData(["incidents", "unresolved-count", "proj-1"], {
      count: 3,
    });
    await settle();
    const writes: number = storage.setItem.mock.calls.length;

    client.setQueryData(["incidents", "unresolved-count", "proj-1"], {
      count: 4,
    });
    await settle();

    expect(storage.setItem).toHaveBeenCalledTimes(writes + 1);
    expect(storedCopy().clientState.queries[0]!.state).toMatchObject({
      data: { count: 4 },
    });
  });

  test("a copy unchanged for an hour is written again, so the day it is kept for counts from now", async () => {
    const realNow: () => number = Date.now.bind(Date);
    let clockOffsetMs: number = 0;
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return realNow() + clockOffsetMs;
    });
    subscribe();
    client.setQueryData(["incidents", "unresolved-count", "proj-1"], {
      count: 3,
    });
    await settle();
    const writes: number = storage.setItem.mock.calls.length;
    const firstTimestamp: number = storedCopy().timestamp;

    // Within the hour, the same data writes nothing.
    client.setQueryData(
      ["incidents", "unresolved-count", "proj-1"],
      (previous: unknown) => {
        return previous;
      },
    );
    await settle();
    expect(storage.setItem).toHaveBeenCalledTimes(writes);

    clockOffsetMs = SNAPSHOT_REWRITE_AFTER_MS + 1;
    client.setQueryData(
      ["incidents", "unresolved-count", "proj-1"],
      (previous: unknown) => {
        return previous;
      },
    );
    await settle();

    expect(storage.setItem).toHaveBeenCalledTimes(writes + 1);
    expect(storedCopy().timestamp).toBeGreaterThan(firstTimestamp);
  });

  test("forgetting the copy - a session ending - deletes it, and the next copy is written whole", async () => {
    subscribe();
    client.setQueryData(["incidents", "unresolved-count", "proj-1"], {
      count: 3,
    });
    await settle();

    await snapshot.forget();
    expect(storage.values.has(KEY)).toBe(false);

    client.setQueryData(["alerts", "unresolved-count", "proj-1"], {
      count: 1,
    });
    await settle();

    expect(storage.values.has(KEY)).toBe(true);
  });
});

describe("Nothing secret goes into the copy", () => {
  test("a query retrying a failed request keeps its data, and not the request's error with its bearer token", async () => {
    let failNext: boolean = false;
    const queryFn: jest.Mock = jest.fn(async () => {
      if (failNext) {
        const error: Error & { config?: unknown } = new Error("Network Error");
        error.config = {
          headers: { Authorization: "Bearer secret-session-token" },
        };
        throw error;
      }
      return { count: 3 };
    });
    subscribe();
    await client.fetchQuery({
      queryKey: ["incidents", "unresolved-count", "proj-1"],
      queryFn: queryFn,
    });

    // A refetch that fails and is retrying: the error is the query's now.
    failNext = true;
    void client
      .fetchQuery({
        queryKey: ["incidents", "unresolved-count", "proj-1"],
        queryFn: queryFn,
        staleTime: 0,
        retry: 1,
        retryDelay: 1_000,
      })
      .catch((): void => {
        // It fails; that is the point.
      });
    client.setQueryData(["alerts", "unresolved-count", "proj-1"], {
      count: 1,
    });
    await settle();

    const value: string = storage.values.get(KEY)!;
    expect(value).not.toContain("secret-session-token");
    expect(value).toContain('"count":3');
  });
});

describe("Opening the app with no signal", () => {
  test("shows the last on-call page and the open incidents from the copy", async () => {
    subscribe();
    client.setQueryData(
      ["oncall", "my-pages", "proj-1", 25],
      [{ _id: "page-1", title: "Checkout is down" }],
    );
    client.setQueryData(["incidents", "proj-1"], incidentList("proj-1", 3));
    await settle();

    // The app closed, and opened again.
    const reopened: QueryClient = new QueryClient();
    await persistQueryClientRestore({
      queryClient: reopened,
      persister: createQueryCacheSnapshot({
        storage: storage,
        key: KEY,
        throttleTime: THROTTLE_MS,
      }).persister,
      maxAge: 24 * 60 * 60 * 1000,
    });

    expect(reopened.getQueryData(["oncall", "my-pages", "proj-1", 25])).toEqual(
      [{ _id: "page-1", title: "Checkout is down" }],
    );
    expect(reopened.getQueryData(["incidents", "proj-1"])).toEqual(
      incidentList("proj-1", 3),
    );
    expect(reopened.getQueryState(["incidents", "proj-1"])?.status).toBe(
      "success",
    );
    reopened.clear();
  });
});
