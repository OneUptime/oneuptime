import * as Linking from "expo-linking";
import { isSsoCallbackUrl } from "../sso/callbackUrl";
import { parseServerPairingUrl } from "../auth/serverPairing";
import { buildInboxDetailNavigation } from "./inboxNavigation";
import type { ProjectNavigationResult } from "../notifications/handlers";

/*
 * Safe Universal & Custom-Scheme Deep Link Router.
 *
 * WHY THIS EXISTS INSTEAD OF NavigationContainer's `linking.enabled = true`:
 *
 * On Android with React Native's new architecture (Fabric), React Navigation's
 * internal `useLinking` hook resolves `getInitialURL()` inside a microtask
 * callback that updates state without scheduling a re-render, leaving the app
 * stuck on a blank screen after startup.
 *
 * Routing deep links explicitly here avoids the Fabric hydration bug while
 * giving us everything an on-call responder actually needs:
 *   1. Universal web links (`https://<server>/dashboard/:projectId/incidents/:id`,
 *      `/alerts/:id`, `/monitors/:id`, `/incident-episodes/:id`,
 *      `/alert-episodes/:id`, `/security-events/cases/:id`, `/on-call-duty/...`)
 *      from Slack, email, SMS, and Pager/Ops tools open the native screen.
 *   2. Custom scheme links (`oneuptime://incident/:projectId/:id`, etc., and
 *      `oneuptime://connect?server=<url>` for QR / self-hosted pairing).
 *   3. Origin verification: universal http(s) links are only accepted for the
 *      configured server's origin (never an unrelated third-party site).
 *   4. Auth, biometric, and project-switch deferral: a link tapped while signed
 *      out or locked is parked until the tabs mount and the target project is
 *      active, then navigated cleanly once.
 *   5. SSO callbacks (`oneuptime://sso-callback`) are never intercepted here;
 *      they belong solely to `sso/deepLink.ts`.
 */

export type DeepLinkEntityType =
  | "incident"
  | "incident-episode"
  | "alert"
  | "alert-episode"
  | "monitor"
  | "security-case";

export type DeepLinkOnCallScreen =
  | "OnCallOverview"
  | "WhoIsOnCall"
  | "OnCallOverrides"
  | "OnCallList";

export type DeepLinkDestination =
  | {
      kind: "connect-server";
      serverUrl: string;
    }
  | {
      kind: "entity";
      entityType: DeepLinkEntityType;
      projectId: string | null;
      entityId: string;
    }
  | {
      kind: "on-call";
      projectId: string | null;
      screen: DeepLinkOnCallScreen;
    }
  | {
      kind: "tab";
      tab: "Home" | "Inbox" | "Monitors";
    };

const RESERVED_SEGMENTS: ReadonlySet<string> = new Set<string>([
  "create",
  "new",
  "settings",
  "setup",
  "templates",
  "episodes",
  "rules",
  "on-call-rules",
  "grouping-rules",
  "severities",
  "states",
  "custom-fields",
  "labels",
  "analytics",
  "insights",
  "reports",
  "view",
  "edit",
]);

const ENTITY_ID_PATTERN: RegExp = /^[A-Za-z0-9_-]+$/;
const HTTP_SCHEME_PATTERN: RegExp = /^https?:\/\//i;
const CUSTOM_SCHEME_PATTERN: RegExp = /^oneuptime:\/\//i;

function isValidEntityId(segment: string | undefined): segment is string {
  if (!segment) {
    return false;
  }

  const trimmed: string = segment.trim();

  if (trimmed.length < 3) {
    return false;
  }

  if (RESERVED_SEGMENTS.has(trimmed.toLowerCase())) {
    return false;
  }

  return ENTITY_ID_PATTERN.test(trimmed);
}

function originOf(rawUrl: string): string | null {
  const match: RegExpMatchArray | null = rawUrl
    .trim()
    .match(/^(https?:\/\/[^/?#]+)/i);

  return match ? match[1]!.toLowerCase() : null;
}

function extractPathSegments(rawUrl: string, stripOrigin: boolean): string[] {
  const withoutFragment: string = rawUrl.trim().split("#")[0]!;
  const withoutQuery: string = withoutFragment.split("?")[0]!;

  let pathPart: string = withoutQuery;

  if (stripOrigin) {
    pathPart = withoutQuery.replace(/^https?:\/\/[^/]+/i, "");
  } else {
    // Custom scheme: `oneuptime://incident/p1/i1` -> `incident/p1/i1`
    pathPart = withoutQuery.replace(/^[a-z][a-z0-9+.-]*:\/\//i, "");
  }

  return pathPart
    .split("/")
    .map((part: string): string => {
      try {
        return decodeURIComponent(part);
      } catch {
        return part;
      }
    })
    .filter((part: string): boolean => {
      return part.length > 0;
    });
}

function parseDashboardSegments(
  segments: string[],
  projectId: string | null,
): DeepLinkDestination | null {
  const section: string | undefined = segments[0]?.toLowerCase();

  if (!section) {
    return null;
  }

  if (section === "home") {
    return { kind: "tab", tab: "Home" };
  }

  if (section === "inbox") {
    return { kind: "tab", tab: "Inbox" };
  }

  if (section === "incidents" || section === "incident") {
    if (segments[1]?.toLowerCase() === "episodes") {
      if (isValidEntityId(segments[2])) {
        return {
          kind: "entity",
          entityType: "incident-episode",
          projectId,
          entityId: segments[2],
        };
      }
      return null;
    }

    if (isValidEntityId(segments[1])) {
      return {
        kind: "entity",
        entityType: "incident",
        projectId,
        entityId: segments[1],
      };
    }

    return null;
  }

  if (section === "incident-episodes" || section === "incident-episode") {
    if (isValidEntityId(segments[1])) {
      return {
        kind: "entity",
        entityType: "incident-episode",
        projectId,
        entityId: segments[1],
      };
    }
    return null;
  }

  if (section === "alerts" || section === "alert") {
    if (segments[1]?.toLowerCase() === "episodes") {
      if (isValidEntityId(segments[2])) {
        return {
          kind: "entity",
          entityType: "alert-episode",
          projectId,
          entityId: segments[2],
        };
      }
      return null;
    }

    if (isValidEntityId(segments[1])) {
      return {
        kind: "entity",
        entityType: "alert",
        projectId,
        entityId: segments[1],
      };
    }

    return null;
  }

  if (section === "alert-episodes" || section === "alert-episode") {
    if (isValidEntityId(segments[1])) {
      return {
        kind: "entity",
        entityType: "alert-episode",
        projectId,
        entityId: segments[1],
      };
    }
    return null;
  }

  if (section === "monitors" || section === "monitor") {
    if (isValidEntityId(segments[1])) {
      return {
        kind: "entity",
        entityType: "monitor",
        projectId,
        entityId: segments[1],
      };
    }
    if (segments.length === 1) {
      return { kind: "tab", tab: "Monitors" };
    }
    return null;
  }

  if (section === "security-events" || section === "security-cases") {
    if (
      segments[1]?.toLowerCase() === "cases" &&
      isValidEntityId(segments[2])
    ) {
      return {
        kind: "entity",
        entityType: "security-case",
        projectId,
        entityId: segments[2],
      };
    }
    if (isValidEntityId(segments[1])) {
      return {
        kind: "entity",
        entityType: "security-case",
        projectId,
        entityId: segments[1],
      };
    }
    return null;
  }

  if (section === "security-case") {
    if (isValidEntityId(segments[1])) {
      return {
        kind: "entity",
        entityType: "security-case",
        projectId,
        entityId: segments[1],
      };
    }
    return null;
  }

  if (section === "on-call-duty" || section === "on-call") {
    const sub: string | undefined = segments[1]?.toLowerCase();

    if (sub === "schedules") {
      return { kind: "on-call", projectId, screen: "WhoIsOnCall" };
    }

    if (sub === "overrides" || sub === "user-overrides") {
      return { kind: "on-call", projectId, screen: "OnCallOverrides" };
    }

    if (sub === "policies") {
      return { kind: "on-call", projectId, screen: "OnCallList" };
    }

    return { kind: "on-call", projectId, screen: "OnCallOverview" };
  }

  return null;
}

/**
 * Pure parser turning an incoming universal or custom-scheme URL into a
 * structured app destination, or null if the URL is not a supported deep link
 * (or belongs to another server / to the SSO callback flow).
 */
export function parseDeepLink(
  url: string | null | undefined,
  configuredServerUrl?: string | null,
): DeepLinkDestination | null {
  if (!url || typeof url !== "string") {
    return null;
  }

  const trimmed: string = url.trim();

  if (!trimmed) {
    return null;
  }

  // SSO callbacks belong strictly to sso/deepLink.ts.
  if (isSsoCallbackUrl(trimmed)) {
    return null;
  }

  // QR / server pairing URI (`oneuptime://connect?server=<url>`).
  const pairing: { serverUrl: string } | null = parseServerPairingUrl(trimmed);

  if (pairing) {
    return {
      kind: "connect-server",
      serverUrl: pairing.serverUrl,
    };
  }

  const isHttp: boolean = HTTP_SCHEME_PATTERN.test(trimmed);

  if (isHttp) {
    if (configuredServerUrl) {
      const incomingOrigin: string | null = originOf(trimmed);
      const expectedOrigin: string | null = originOf(configuredServerUrl);

      if (
        !incomingOrigin ||
        !expectedOrigin ||
        incomingOrigin !== expectedOrigin
      ) {
        return null;
      }
    }

    const segments: string[] = extractPathSegments(trimmed, true);

    if (segments.length === 0) {
      return null;
    }

    // Standard OneUptime dashboard URL: /dashboard/:projectId/<resource>/...
    if (segments[0]!.toLowerCase() === "dashboard") {
      const projectId: string | undefined = segments[1];

      if (!isValidEntityId(projectId)) {
        return null;
      }

      return parseDashboardSegments(segments.slice(2), projectId);
    }

    // Short web links without /dashboard/:projectId -> target active project.
    return parseDashboardSegments(segments, null);
  }

  // Custom scheme: `oneuptime://...`
  if (!CUSTOM_SCHEME_PATTERN.test(trimmed)) {
    return null;
  }

  const segments: string[] = extractPathSegments(trimmed, false);

  if (segments.length === 0) {
    return null;
  }

  const head: string = segments[0]!.toLowerCase();

  if (head === "dashboard" && isValidEntityId(segments[1])) {
    return parseDashboardSegments(segments.slice(2), segments[1]);
  }

  /*
   * Custom-scheme two-id form: `oneuptime://incident/:projectId/:incidentId`
   * (matching the route structure previously declared in RootNavigator's linking config).
   */
  if (
    segments.length >= 3 &&
    isValidEntityId(segments[1]) &&
    isValidEntityId(segments[2]) &&
    (head === "incident" ||
      head === "incidents" ||
      head === "incident-episode" ||
      head === "incident-episodes" ||
      head === "alert" ||
      head === "alerts" ||
      head === "alert-episode" ||
      head === "alert-episodes" ||
      head === "monitor" ||
      head === "monitors" ||
      head === "security-case" ||
      head === "security-cases")
  ) {
    return parseDashboardSegments([head, segments[2]!], segments[1]!);
  }

  // Single-id or section form: `oneuptime://incidents/:id`, `oneuptime://on-call`, etc.
  return parseDashboardSegments(segments, null);
}

/*
 * ---------------------------------------------------------------------------
 * Pending Deep-Link Controller
 * ---------------------------------------------------------------------------
 */

interface NavigationLike {
  isReady: () => boolean;
  getRootState: () => { routeNames?: unknown } | undefined;
  navigate: (name: string, params?: unknown) => void;
}

let deepLinkNavigationRef: NavigationLike | null = null;
let pendingDestination: DeepLinkDestination | null = null;
let deepLinkProjectGuard:
  | ((projectId: string) => ProjectNavigationResult)
  | null = null;
let activeProjectIdReader: (() => string | null) | null = null;
let serverPairingHandler: ((serverUrl: string) => void) | null = null;

export function setDeepLinkNavigationRef(ref: unknown): void {
  deepLinkNavigationRef = (ref as NavigationLike) ?? null;
}

export function setDeepLinkProjectGuard(
  guard: ((projectId: string) => ProjectNavigationResult) | null,
  getActiveProjectId?: (() => string | null) | null,
): void {
  deepLinkProjectGuard = guard;
  activeProjectIdReader = getActiveProjectId ?? null;
}

export function setServerPairingHandler(
  handler: ((serverUrl: string) => void) | null,
): void {
  serverPairingHandler = handler;
}

export function clearPendingDeepLink(): void {
  pendingDestination = null;
}

export function getPendingDeepLinkForTesting(): DeepLinkDestination | null {
  return pendingDestination;
}

function targetTabForDestination(
  destination: DeepLinkDestination,
): string | null {
  switch (destination.kind) {
    case "connect-server":
      return null;
    case "tab":
      return destination.tab;
    case "on-call":
      return "OnCall";
    case "entity":
      return destination.entityType === "monitor" ? "Monitors" : "Inbox";
  }
}

function isTabMounted(tabName: string): boolean {
  if (!deepLinkNavigationRef?.isReady()) {
    return false;
  }

  const routeNames: unknown = deepLinkNavigationRef.getRootState()?.routeNames;

  return Array.isArray(routeNames) && routeNames.includes(tabName);
}

function executeDeepLinkNavigation(
  destination: Exclude<DeepLinkDestination, { kind: "connect-server" }>,
  resolvedProjectId: string,
): void {
  if (!deepLinkNavigationRef) {
    return;
  }

  if (destination.kind === "tab") {
    deepLinkNavigationRef.navigate(destination.tab);
    return;
  }

  if (destination.kind === "on-call") {
    if (destination.screen === "OnCallOverview") {
      deepLinkNavigationRef.navigate("OnCall");
      return;
    }

    deepLinkNavigationRef.navigate("OnCall", {
      screen: destination.screen,
      initial: false,
    });
    return;
  }

  switch (destination.entityType) {
    case "incident":
      deepLinkNavigationRef.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "IncidentDetail",
          params: {
            incidentId: destination.entityId,
            projectId: resolvedProjectId,
          },
        }),
      );
      break;
    case "incident-episode":
      deepLinkNavigationRef.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "IncidentEpisodeDetail",
          params: {
            episodeId: destination.entityId,
            projectId: resolvedProjectId,
          },
        }),
      );
      break;
    case "alert":
      deepLinkNavigationRef.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "AlertDetail",
          params: {
            alertId: destination.entityId,
            projectId: resolvedProjectId,
          },
        }),
      );
      break;
    case "alert-episode":
      deepLinkNavigationRef.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "AlertEpisodeDetail",
          params: {
            episodeId: destination.entityId,
            projectId: resolvedProjectId,
          },
        }),
      );
      break;
    case "security-case":
      deepLinkNavigationRef.navigate(
        "Inbox",
        buildInboxDetailNavigation({
          name: "SecurityCaseDetail",
          params: {
            caseId: destination.entityId,
            projectId: resolvedProjectId,
          },
        }),
      );
      break;
    case "monitor":
      deepLinkNavigationRef.navigate("Monitors", {
        screen: "MonitorDetail",
        initial: false,
        params: {
          monitorId: destination.entityId,
          projectId: resolvedProjectId,
        },
      });
      break;
  }
}

/**
 * Queues a parsed deep link and delivers it immediately when the navigator
 * and project context are ready.
 */
export function queueDeepLinkDestination(
  destination: DeepLinkDestination,
): void {
  if (destination.kind === "connect-server") {
    if (serverPairingHandler) {
      serverPairingHandler(destination.serverUrl);
      return;
    }
    pendingDestination = destination;
    return;
  }

  pendingDestination = destination;
  processPendingDeepLink();
}

/**
 * Attempts to deliver any parked deep link once navigation, auth, biometric
 * unlock, and project selection have settled.
 */
export function processPendingDeepLink(): void {
  if (!pendingDestination) {
    return;
  }

  const destination: DeepLinkDestination = pendingDestination;

  if (destination.kind === "connect-server") {
    if (serverPairingHandler) {
      pendingDestination = null;
      serverPairingHandler(destination.serverUrl);
    }
    return;
  }

  const tabRoute: string | null = targetTabForDestination(destination);

  if (!tabRoute || !isTabMounted(tabRoute)) {
    return;
  }

  const requestedProjectId: string | null =
    destination.kind === "tab" ? null : destination.projectId;

  if (requestedProjectId) {
    const projectResult: ProjectNavigationResult =
      deepLinkProjectGuard?.(requestedProjectId) ?? "ready";

    if (projectResult === "switching") {
      return;
    }

    pendingDestination = null;

    if (projectResult === "unavailable") {
      return;
    }

    executeDeepLinkNavigation(destination, requestedProjectId);
    return;
  }

  const resolvedProjectId: string = activeProjectIdReader?.() ?? "";

  // Entity routes without a projectId wait for activeProject when projects are loading.
  if (destination.kind === "entity" && !resolvedProjectId) {
    if (deepLinkProjectGuard) {
      // Wait for active project to settle if still loading.
      return;
    }
  }

  pendingDestination = null;
  executeDeepLinkNavigation(destination, resolvedProjectId);
}

/**
 * Parses an incoming URL against `configuredServerUrl` and queues navigation
 * if valid. Returns true when the URL was recognized and handled.
 */
export function handleIncomingDeepLinkUrl(
  url: string | null | undefined,
  configuredServerUrl?: string | null,
): boolean {
  const destination: DeepLinkDestination | null = parseDeepLink(
    url,
    configuredServerUrl,
  );

  if (!destination) {
    return false;
  }

  queueDeepLinkDestination(destination);
  return true;
}

/**
 * Safely subscribes to both initial launch URL and runtime `url` events
 * without relying on NavigationContainer's broken Android Fabric `useLinking`.
 */
export function subscribeToDeepLinks(
  getConfiguredServerUrl: () => Promise<string>,
): () => void {
  let active: boolean = true;

  const dispatch: (url: string | null | undefined) => void = (
    url: string | null | undefined,
  ): void => {
    if (!url || !active) {
      return;
    }

    // Pairing links do not depend on the currently stored server URL.
    if (parseServerPairingUrl(url)) {
      handleIncomingDeepLinkUrl(url, null);
      return;
    }

    void getConfiguredServerUrl()
      .then((serverUrl: string): void => {
        if (active) {
          handleIncomingDeepLinkUrl(url, serverUrl);
        }
      })
      .catch((): void => {
        if (active) {
          handleIncomingDeepLinkUrl(url, null);
        }
      });
  };

  let subscription: { remove: () => void } | null = null;

  if (typeof Linking.addEventListener === "function") {
    subscription = Linking.addEventListener(
      "url",
      (event: { url: string }): void => {
        dispatch(event.url);
      },
    );
  }

  if (typeof Linking.getInitialURL === "function") {
    void Linking.getInitialURL()
      .then((initialUrl: string | null): void => {
        dispatch(initialUrl);
      })
      .catch((): void => {
        // Malformed launch URL should never block app startup.
      });
  }

  return (): void => {
    active = false;
    subscription?.remove();
  };
}
