import AsyncStorage from "@react-native-async-storage/async-storage";
import { QueryClient, type Query } from "@tanstack/react-query";
import type { Persister } from "@tanstack/react-query-persist-client";
import {
  createQueryCacheSnapshot,
  type QueryCacheSnapshot,
} from "./queryCacheSnapshot";

export const QUERY_CACHE_STORAGE_KEY: string = "oneuptime_query_cache_v1";
export const QUERY_CACHE_MAX_AGE_MS: number = 1000 * 60 * 60 * 24; // 24 hours

/**
 * The one react-query cache the whole app shares.
 *
 * It lives in its own module rather than being constructed inside App.tsx
 * because signing out has to be able to EMPTY it, and AuthProvider - which is
 * rendered by App - has no way to reach a client that only exists as a local
 * inside its parent. Everything that reads data goes through the provider in
 * App.tsx, so this module is the single instance; importing it from anywhere
 * else must never mean constructing a second one.
 *
 * The 24 hour gcTime is what makes the sharing dangerous as well as useful. A
 * responder's alerts, incidents and internal notes stay resident for a day
 * after the last screen that wanted them unmounted, under keys that carry no
 * account identity at all - ["alerts", "all-projects"], ["incidents",
 * projectId, ...]. That is deliberate: an on-call phone that comes out of a
 * pocket on a dead cell connection should still show the page that woke its
 * owner, even across OS process restarts. It also means BOTH the in-memory
 * cache and its persisted AsyncStorage snapshot MUST be cleared when a session
 * ends, which AuthProvider does on both the sign-out and auth-failure paths.
 *
 * react-query is told when the app leaves the screen and when the phone loses
 * its network (api/queryManagers). The defaults below keep every query doing
 * what it did before it was told:
 *
 *   - networkMode "always": a query asks the server whatever NetInfo says. A
 *     query told it is offline would wait without failing and without
 *     loading, and a screen that has never loaded would show its empty state -
 *     "no incidents" - instead of its error. Mutations likewise fail offline
 *     rather than wait and go through later, unseen.
 *   - no refetch on coming back to the app, or on the network coming back: a
 *     return would otherwise refetch every query of every screen still
 *     mounted, tens of requests each time the app is switched to.
 *
 * A query that wants more asks for it: the tab bar's badge waits for the
 * network and catches up on a return (hooks/useInboxBadgeCount).
 */
export const queryClient: QueryClient = new QueryClient({
  defaultOptions: {
    queries: {
      gcTime: QUERY_CACHE_MAX_AGE_MS,
      networkMode: "always",
      refetchOnWindowFocus: false,
      refetchOnReconnect: false,
    },
    mutations: {
      networkMode: "always",
    },
  },
});

/**
 * Queries that must never be written to persistent disk storage because their
 * payload carries a bearer/capability URL or secret.
 */
export function shouldDehydratePersistedQuery(query: Query): boolean {
  if (query.state.status !== "success") {
    return false;
  }

  const key: readonly unknown[] = query.queryKey;

  // Personal calendar feed URLs are bearer credentials; never persist them.
  if (key[0] === "oncall" && key[1] === "calendar-feed") {
    return false;
  }

  /*
   * `override-team-people` stores a Map<string, Set<string>> (membersByTeam),
   * which JSON.stringify turns into `{}` and crashes cold-start readers with
   * `membersByTeam.get is not a function`.
   */
  if (key[0] === "override-team-people") {
    return false;
  }

  return true;
}

/*
 * The copy on the phone (api/queryCacheSnapshot): what a responder works from
 * first, at most 512K characters, written only when a query's data changed -
 * at most once a second, so that what just loaded is on the phone if the
 * phone closes the app soon after.
 */
const queryCacheSnapshot: QueryCacheSnapshot = createQueryCacheSnapshot({
  storage: AsyncStorage,
  key: QUERY_CACHE_STORAGE_KEY,
  throttleTime: 1000,
});

export const queryCachePersister: Persister = queryCacheSnapshot.persister;

export const queryCachePersistOptions: {
  persister: Persister;
  maxAge: number;
  dehydrateOptions: {
    shouldDehydrateQuery: (query: Query) => boolean;
  };
} = {
  persister: queryCachePersister,
  maxAge: QUERY_CACHE_MAX_AGE_MS,
  dehydrateOptions: {
    shouldDehydrateQuery: shouldDehydratePersistedQuery,
  },
};

/**
 * Clears the in-memory query cache synchronously (so the next render sees an
 * empty cache immediately) and deletes the persisted snapshot from storage.
 */
export function clearPersistedQueryCache(): void {
  queryClient.clear();
  void queryCacheSnapshot.forget().catch((): void => {
    // Best-effort disk wipe; in-memory cache is already empty.
  });
}
