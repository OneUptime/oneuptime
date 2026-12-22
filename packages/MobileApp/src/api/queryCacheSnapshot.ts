import type { DehydratedState } from "@tanstack/react-query";
import { createAsyncStoragePersister } from "@tanstack/query-async-storage-persister";
import type {
  PersistedClient,
  Persister,
} from "@tanstack/react-query-persist-client";

/*
 * The copy of the query cache kept on the phone (api/queryClient), so that an
 * on-call phone that comes out of a pocket on a dead cell connection still
 * shows what it showed, after the app was closed.
 *
 * It was the whole cache - every list, record, timeline and note of the last
 * day - made into one string on the JavaScript thread and written as one
 * value, at most once a second whenever any query changed, the badge's timer
 * getting the same counts back included. Now:
 *
 *   - The copy is at most SNAPSHOT_BUDGET_CHARACTERS long. On Android,
 *     AsyncStorage keeps the value in one SQLite row, and a row past 2 MB
 *     cannot be read back: the copy was lost just when it had grown the most.
 *     What a responder works from goes in first - on-call, incidents, alerts,
 *     their episodes and security cases - newest first, then everything else,
 *     newest first, as far as the budget goes. What is left out loads when
 *     the phone is online, as it always did.
 *   - A query whose data has not changed since the last copy is not made
 *     into a string again: its string from then is used.
 *   - When no query's data changed, nothing is written. react-query keeps the
 *     same data object when a refetch brings the same data back, so the
 *     badge's timer writes nothing. Once an hour the copy is written anyway,
 *     so the day it is kept for counts from when its data was last confirmed.
 *
 * And no copy holds why a query last failed: a query retrying a failed
 * request carries the request's error, and the error's request settings
 * carry the person's bearer token.
 */

/*
 * 512K characters is at most 1.5 MB of UTF-8 (three bytes for a character of
 * a CJK title), under the 2 MB a row can be read back with.
 */
export const SNAPSHOT_BUDGET_CHARACTERS: number = 512 * 1024;
export const SNAPSHOT_REWRITE_AFTER_MS: number = 60 * 60 * 1000;

type DehydratedQuery = DehydratedState["queries"][number];

/*
 * The first part of the query keys of what a responder works from, as one
 * record or many ("incident", "incidents"), and anything of theirs after a
 * hyphen ("incident-feed", "incidents-..."), so that a new kind of these
 * records' queries - an incident's postmortem, an alert's notes - is one of
 * them without being listed here.
 */
const RESPONDER_KEY_PREFIXES: ReadonlyArray<string> = [
  "oncall",
  "on-call",
  "incident",
  "alert",
  "security-case",
];

export function isResponderQuery(queryKey: readonly unknown[]): boolean {
  const family: unknown = queryKey[0];

  if (typeof family !== "string") {
    return false;
  }

  return RESPONDER_KEY_PREFIXES.some((prefix: string): boolean => {
    return [prefix, `${prefix}s`].some((name: string): boolean => {
      return family === name || family.startsWith(`${name}-`);
    });
  });
}

function inCopyOrder(left: DehydratedQuery, right: DehydratedQuery): number {
  const leftIsResponder: boolean = isResponderQuery(left.queryKey);
  const rightIsResponder: boolean = isResponderQuery(right.queryKey);

  if (leftIsResponder !== rightIsResponder) {
    return leftIsResponder ? -1 : 1;
  }

  return right.state.dataUpdatedAt - left.state.dataUpdatedAt;
}

// A query as the copy keeps it: its data, and nothing of a fetch on its way or failed.
function asKept(query: DehydratedQuery): DehydratedQuery {
  return {
    ...query,
    state: {
      ...query.state,
      error: null,
      fetchFailureCount: 0,
      fetchFailureReason: null,
      fetchMeta: null,
      fetchStatus: "idle",
    },
  };
}

interface KeptQuery {
  // The query's data its string was made from.
  data: unknown;
  // The string, or null when it did not fit in the copy.
  json: string | null;
  size: number;
}

export interface SnapshotStorage {
  getItem: (key: string) => Promise<string | null | undefined>;
  setItem: (key: string, value: string) => Promise<unknown>;
  removeItem: (key: string) => Promise<void>;
}

export interface QueryCacheSnapshot {
  persister: Persister;
  // Forgets the copy, on the phone and in memory: a session ended.
  forget: () => Promise<void>;
}

export function createQueryCacheSnapshot(options: {
  storage: SnapshotStorage;
  key: string;
  throttleTime: number;
  budgetCharacters?: number;
  rewriteAfterMs?: number;
}): QueryCacheSnapshot {
  const budget: number = options.budgetCharacters ?? SNAPSHOT_BUDGET_CHARACTERS;
  const rewriteAfterMs: number =
    options.rewriteAfterMs ?? SNAPSHOT_REWRITE_AFTER_MS;

  // By query hash: what the last copy made of each query the cache had.
  let kept: Map<string, KeptQuery> = new Map<string, KeptQuery>();
  let lastCopy: string | null = null;
  let lastCopyMadeAtMs: number = 0;
  // The copy on the phone, as far as this run of the app knows.
  let stored: string | null = null;

  function isLastCopy(client: PersistedClient): boolean {
    if (lastCopy === null || client.clientState.mutations.length > 0) {
      return false;
    }

    const queries: Array<DehydratedQuery> = client.clientState.queries;

    if (queries.length !== kept.size) {
      return false;
    }

    return queries.every((query: DehydratedQuery): boolean => {
      return kept.get(query.queryHash)?.data === query.state.data;
    });
  }

  function serialize(client: PersistedClient): string {
    const nowMs: number = Date.now();

    if (
      lastCopy !== null &&
      nowMs - lastCopyMadeAtMs < rewriteAfterMs &&
      isLastCopy(client)
    ) {
      return lastCopy;
    }

    const head: string = `{"buster":${JSON.stringify(
      client.buster,
    )},"timestamp":${String(client.timestamp)},"clientState":{"mutations":${JSON.stringify(
      client.clientState.mutations,
    )},"queries":[`;
    const tail: string = "]}}";
    const ordered: Array<DehydratedQuery> = [
      ...client.clientState.queries,
    ].sort(inCopyOrder);
    const next: Map<string, KeptQuery> = new Map<string, KeptQuery>();
    const parts: Array<string> = [];
    let used: number = head.length + tail.length;

    for (const query of ordered) {
      const before: KeptQuery | undefined = kept.get(query.queryHash);
      const unchanged: KeptQuery | undefined =
        before && before.data === query.state.data ? before : undefined;
      const separator: number = parts.length > 0 ? 1 : 0;

      // Known not to fit, and not made into a string again to find that out.
      if (
        unchanged &&
        unchanged.json === null &&
        used + separator + unchanged.size > budget
      ) {
        next.set(query.queryHash, unchanged);
        continue;
      }

      const json: string =
        unchanged && unchanged.json !== null
          ? unchanged.json
          : JSON.stringify(asKept(query));
      const fits: boolean = used + separator + json.length <= budget;

      if (fits) {
        parts.push(json);
        used += separator + json.length;
      }

      next.set(query.queryHash, {
        data: query.state.data,
        json: fits ? json : null,
        size: json.length,
      });
    }

    kept = next;
    lastCopy = `${head}${parts.join(",")}${tail}`;
    lastCopyMadeAtMs = nowMs;

    return lastCopy;
  }

  // Writes only a copy that differs from the one on the phone.
  const storage: SnapshotStorage = {
    getItem: (key: string): Promise<string | null | undefined> => {
      return options.storage.getItem(key);
    },
    setItem: async (key: string, value: string): Promise<void> => {
      if (value === stored) {
        return;
      }

      await options.storage.setItem(key, value);
      stored = value;
    },
    removeItem: async (key: string): Promise<void> => {
      stored = null;
      await options.storage.removeItem(key);
    },
  };

  return {
    persister: createAsyncStoragePersister({
      storage: storage,
      key: options.key,
      throttleTime: options.throttleTime,
      serialize: serialize,
    }),
    forget: async (): Promise<void> => {
      kept = new Map<string, KeptQuery>();
      lastCopy = null;
      lastCopyMadeAtMs = 0;
      await storage.removeItem(options.key);
    },
  };
}
