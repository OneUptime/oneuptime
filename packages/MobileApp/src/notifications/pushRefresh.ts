import {
  focusManager,
  type Query,
  type QueryClient,
} from "@tanstack/react-query";

/*
 * A push about an incident, an alert, one of their episodes or a security
 * case is news the app's cached lists and the tab bar's badge have not had
 * yet: the record is new, or its state changed. This refreshes what the push
 * is about, in the push's project, the moment it arrives - the badge no
 * longer waits for its timer (hooks/useInboxBadgeCount) to count the
 * incident that just paged its owner.
 *
 * What is refreshed is the counts and lists of the push's kind of record -
 * incidents and incident episodes for an incident or incident episode,
 * alerts and alert episodes for an alert or alert episode, security cases
 * for a security case - and, for an incident or an alert (what pages are
 * about), the responder's own list of pages.
 * Only the queries a mounted screen is showing ask the server again; the rest
 * are marked out of date and load fresh when next shown.
 *
 * A burst of pushes - an outage paging about twenty alerts in a minute - asks
 * the server at most twice per kind of record and project in each 10 seconds:
 * once for the first push, and once at the end of the 10 seconds for all the
 * pushes that came after it.
 */
export const PUSH_REFRESH_WINDOW_MS: number = 10 * 1000;

interface PushRefreshKind {
  name: string;
  // The first part of the query keys of this kind of record's lists and counts.
  families: ReadonlySet<string>;
  // A page is about one of these; the responder's pages list gains it.
  isPaged: boolean;
}

const INCIDENTS: PushRefreshKind = {
  name: "incidents",
  families: new Set<string>(["incidents", "incident-episodes"]),
  isPaged: true,
};

const ALERTS: PushRefreshKind = {
  name: "alerts",
  families: new Set<string>(["alerts", "alert-episodes"]),
  isPaged: true,
};

const SECURITY_CASES: PushRefreshKind = {
  name: "security-cases",
  families: new Set<string>(["security-cases", "security-cases-open-count"]),
  isPaged: false,
};

function kindOfPush(entityType: unknown): PushRefreshKind | null {
  switch (entityType) {
    case "incident":
    case "incident-episode":
      return INCIDENTS;
    case "alert":
    case "alert-episode":
      return ALERTS;
    case "security-case":
      return SECURITY_CASES;
    default:
      return null;
  }
}

interface PushRefreshTarget {
  kind: PushRefreshKind;
  // The push's project; null when the push names none, which refreshes every project.
  projectId: string | null;
}

export function pushRefreshTarget(data: unknown): PushRefreshTarget | null {
  if (!data || typeof data !== "object") {
    return null;
  }

  const fields: { entityType?: unknown; projectId?: unknown } = data as {
    entityType?: unknown;
    projectId?: unknown;
  };
  const kind: PushRefreshKind | null = kindOfPush(fields.entityType);

  if (!kind) {
    return null;
  }

  return {
    kind: kind,
    projectId:
      typeof fields.projectId === "string" && fields.projectId.length > 0
        ? fields.projectId
        : null,
  };
}

/*
 * Whether a query is one a push refreshes. Every list and count key names
 * its project: ["incidents", projectId, ...filters] for a list,
 * ["incidents", "unresolved-count", projectId] for a count.
 */
export function isRefreshedByPush(
  queryKey: readonly unknown[],
  target: PushRefreshTarget,
): boolean {
  if (target.kind.isPaged && queryKey[0] === "oncall") {
    return queryKey[1] === "my-pages";
  }

  const family: unknown = queryKey[0];

  if (typeof family !== "string" || !target.kind.families.has(family)) {
    return false;
  }

  return target.projectId === null || queryKey.includes(target.projectId);
}

function refresh(queryClient: QueryClient, target: PushRefreshTarget): void {
  void queryClient
    .invalidateQueries(
      {
        predicate: (query: Query): boolean => {
          return isRefreshedByPush(query.queryKey, target);
        },
        /*
         * Away from the screen, nothing asks the server: the queries are
         * marked out of date, and the badge catches up when the app comes
         * back (it refetches out-of-date counts then).
         */
        refetchType: focusManager.isFocused() ? "active" : "none",
      },
      // A refresh already on its way answers this push too.
      { cancelRefetch: false },
    )
    .catch((): void => {
      // A failed refresh shows on the screens that asked; the timer tries again.
    });
}

interface RefreshWindow {
  lastRefreshAtMs: number;
  trailing: ReturnType<typeof setTimeout> | null;
}

const refreshWindows: Map<string, RefreshWindow> = new Map<
  string,
  RefreshWindow
>();

/*
 * Refreshes what a push is about (its notification's data), or nothing when
 * the push is about something no list or badge shows.
 */
export function refreshForPush(queryClient: QueryClient, data: unknown): void {
  const target: PushRefreshTarget | null = pushRefreshTarget(data);

  if (!target) {
    return;
  }

  const windowKey: string = `${target.kind.name}|${target.projectId ?? "*"}`;
  const nowMs: number = Date.now();
  const refreshWindow: RefreshWindow | undefined =
    refreshWindows.get(windowKey);

  if (
    !refreshWindow ||
    nowMs - refreshWindow.lastRefreshAtMs >= PUSH_REFRESH_WINDOW_MS
  ) {
    refreshWindows.set(windowKey, { lastRefreshAtMs: nowMs, trailing: null });
    refresh(queryClient, target);
    return;
  }

  if (refreshWindow.trailing) {
    // The refresh at the end of this window will answer this push too.
    return;
  }

  refreshWindow.trailing = setTimeout(
    (): void => {
      refreshWindow.trailing = null;
      refreshWindow.lastRefreshAtMs = Date.now();
      refresh(queryClient, target);
    },
    refreshWindow.lastRefreshAtMs + PUSH_REFRESH_WINDOW_MS - nowMs,
  );
}

// For tests: forgets every window, and cancels the refreshes waiting in them.
export function resetPushRefreshWindows(): void {
  for (const refreshWindow of refreshWindows.values()) {
    if (refreshWindow.trailing) {
      clearTimeout(refreshWindow.trailing);
    }
  }
  refreshWindows.clear();
}
