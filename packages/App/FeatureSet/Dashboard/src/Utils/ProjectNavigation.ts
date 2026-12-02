import ProductKey from "Common/Types/Product/ProductKey";

/*
 * Dashboard pages that live outside any project: the user profile pages, the
 * cross-project inboxes, project invitations, on-call policies and logout.
 * Their URLs carry no project id, so the `currentRoute.includes(projectId)`
 * test below can never be true for them -- which is exactly why selecting a
 * project used to throw the user off whichever of these pages they had just
 * deep-linked, bookmarked or reloaded, and onto the project home page.
 *
 * Written out rather than read from RouteMap so this module stays free of the
 * dashboard route graph and its browser-only dependencies, and so the
 * select/switch matrix remains testable without a DOM. ProjectNavigation.test
 * reads RouteMap's source and fails if a project-independent route is added
 * without being listed here, so the two cannot drift apart silently.
 *
 * /dashboard (INIT) and /dashboard/welcome (WELCOME) are deliberately absent.
 * They are the two routes whose whole purpose is to hand the user off into a
 * project: /dashboard is the post-login landing page, and /dashboard/welcome is
 * where a brand new project is created -- ProjectPicker calls onProjectSelected
 * with the freshly created project, and the navigation this helper returns is
 * what carries the user into it. Exempting either would strand the user on a
 * loader or a welcome screen.
 *
 * /dashboard/connect-return is listed although it, too, hands the user into a
 * project: it carries them to a particular page of it - the Slack, Microsoft
 * Teams or Code page a connection came back to - and does so
 * itself, once a project is selected. Sending them to the project's home
 * instead would lose where they were going and what happened.
 *
 * /dashboard/status-pages/<id>/resources is listed for the same reason: a
 * status page's preview links its owner there by the page's id alone
 * (#9180), and the page finds the project the status page is in and carries
 * them to its Resources itself (OpenStatusPageResources). The boot-time
 * selection would otherwise send them to the open project's home before it
 * could.
 */
export const projectIndependentRoutes: Array<string> = [
  "/dashboard/user-profile/overview",
  "/dashboard/user-profile/password-management",
  "/dashboard/user-profile/passkeys",
  "/dashboard/user-profile/two-factor-auth",
  "/dashboard/user-profile/active-sessions",
  "/dashboard/user-profile/profile-picture",
  "/dashboard/user-profile/delete-account",
  "/dashboard/active-incidents",
  "/dashboard/active-alerts",
  "/dashboard/active-alert-episodes",
  "/dashboard/active-incident-episodes",
  "/dashboard/project-invitations",
  "/dashboard/my-on-call-policies",
  "/dashboard/connect-return",
  "/dashboard/status-pages",
  "/dashboard/logout",
];

/**
 * Whether the user is currently sitting on a page that belongs to no project,
 * and therefore should not be navigated away from just because a project got
 * selected underneath them. Tolerates a trailing slash, a query string and a
 * fragment, because this is matched against a live browser URL.
 */
export function isProjectIndependentRoute(currentRoute: string): boolean {
  const path: string = currentRoute
    .split("?")[0]!
    .split("#")[0]!
    .replace(/\/+$/, "");

  return projectIndependentRoutes.some((routePath: string): boolean => {
    return path === routePath || path.startsWith(routePath + "/");
  });
}

export interface ProjectSelectionNavigationInput {
  /** The current route as a string (e.g. Navigation.getCurrentRoute().toString()). */
  currentRoute: string;
  /** The id of the project that was just selected. */
  selectedProjectId: string | undefined;
  /**
   * The id of the project App had in memory BEFORE this selection, or null on
   * a fresh boot (login / page reload / auto-select) where no project-scoped
   * page has rendered in this document yet. Deliberately NOT the persisted
   * localStorage project id — that survives reloads, and using it would turn
   * every fresh login back into a full document reload.
   */
  previousProjectId: string | null;
  /**
   * Optional list of products hidden or switched off in the destination
   * project. If the user is on one of these products when switching projects,
   * we fall back to the destination project's Home instead of carrying them
   * onto a product the target project hides or disables.
   */
  disabledProducts?: ReadonlyArray<ProductKey> | undefined;
}

/*
 * Pure mapping from URL prefixes under `/dashboard/:projectId/` to the
 * ProductKey that owns them, matching ProductOfRoute.ts without pulling in
 * RouteMap or browser globals.
 */
const PRODUCT_PREFIX_TO_KEY: Readonly<Record<string, ProductKey>> = {
  monitors: ProductKey.Monitors,
  "monitor-groups": ProductKey.Monitors,
  incidents: ProductKey.Incidents,
  alerts: ProductKey.Alerts,
  "on-call-duty": ProductKey.OnCall,
  "status-pages": ProductKey.StatusPages,
  "scheduled-maintenance-events": ProductKey.ScheduledMaintenance,
  slos: ProductKey.Slos,
  logs: ProductKey.Logs,
  metrics: ProductKey.Metrics,
  traces: ProductKey.Traces,
  profiles: ProductKey.Profiles,
  exceptions: ProductKey.Exceptions,
  llm: ProductKey.Llm,
  "data-observability": ProductKey.DataObservability,
  topology: ProductKey.Topology,
  "security-events": ProductKey.SecurityEvents,
  "data-security": ProductKey.DataSecurity,
  "ai/chat": ProductKey.AIChat,
  "ai/insights": ProductKey.AIInsights,
  code: ProductKey.Code,
  "code-repository": ProductKey.Code,
  "ai-agent-tasks": ProductKey.Code,
  inventory: ProductKey.Inventory,
  service: ProductKey.Services,
  databases: ProductKey.Databases,
  queues: ProductKey.Queues,
  rum: ProductKey.Rum,
  host: ProductKey.Hosts,
  hosts: ProductKey.Hosts,
  kubernetes: ProductKey.Kubernetes,
  docker: ProductKey.Docker,
  "docker-swarm": ProductKey.DockerSwarm,
  podman: ProductKey.Podman,
  proxmox: ProductKey.Proxmox,
  openstack: ProductKey.OpenStack,
  vmware: ProductKey.VMware,
  "xcp-ng": ProductKey.XcpNg,
  ceph: ProductKey.Ceph,
  "storage-arrays": ProductKey.StorageArrays,
  "network-devices": ProductKey.Network,
  "network-sites": ProductKey.Network,
  iot: ProductKey.IoT,
  cloud: ProductKey.Cloud,
  "app-platforms": ProductKey.AppPlatforms,
  serverless: ProductKey.Serverless,
  dashboards: ProductKey.Dashboards,
  workflows: ProductKey.Workflows,
  runbooks: ProductKey.Runbooks,
  forms: ProductKey.Forms,
  users: ProductKey.Users,
  teams: ProductKey.Teams,
  settings: ProductKey.ProjectSettings,
};

/*
 * Segments that identify one specific record belonging to the old project:
 * UUIDs, 24-hex Mongo-style ObjectIDs, long hex trace/profile IDs, pure
 * numeric IDs, and RUM person IDs ("u-<hex>").
 */
const RECORD_ID_SEGMENT: RegExp =
  /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{16,}|\d+|u-[0-9a-f]{8,})$/i;

/*
 * Record detail prefixes whose immediate path before `:id` is NOT a valid list
 * page in RouteMap.ts — rewrite them to the real parent list route so
 * switching projects from a record page never lands on a 404.
 */
const NON_LIST_RECORD_PARENT_REWRITES: Readonly<Record<string, string>> = {
  "traces/view": "traces",
  "profiles/view": "profiles",
  "network-sites/view": "network-sites",
  "inventory/item": "inventory",
  "code/tasks": "code",
  "incidents/settings/label-rules/episodes": "incidents/settings/label-rules",
  "incidents/settings/owner-rules/episodes": "incidents/settings/owner-rules",
  "incidents/settings/privacy-rules/episodes":
    "incidents/settings/privacy-rules",
  "alerts/settings/label-rules/episodes": "alerts/settings/label-rules",
  "alerts/settings/owner-rules/episodes": "alerts/settings/owner-rules",
  "alerts/settings/privacy-rules/episodes": "alerts/settings/privacy-rules",
  "on-call-duty/settings/label-rules/schedules":
    "on-call-duty/settings/label-rules",
  "on-call-duty/settings/owner-rules/schedules":
    "on-call-duty/settings/owner-rules",
  "on-call-duty/settings/label-rules/incoming-call-policies":
    "on-call-duty/settings/label-rules",
  "on-call-duty/settings/owner-rules/incoming-call-policies":
    "on-call-duty/settings/owner-rules",
  "data-observability/settings/owner-rules/pipelines":
    "data-observability/settings/owner-rules",
  "ai/chat": "",
};

/**
 * Determine which ProductKey owns the given sub-path segments (relative to
 * `/dashboard/:projectId/`), or null for project-level areas like Home.
 */
export function getProductKeyForSubPath(
  segments: ReadonlyArray<string>,
): ProductKey | null {
  if (segments.length === 0) {
    return null;
  }

  if (segments.length >= 2) {
    const twoSegmentKey: ProductKey | undefined =
      PRODUCT_PREFIX_TO_KEY[`${segments[0]}/${segments[1]}`];

    if (twoSegmentKey) {
      return twoSegmentKey;
    }
  }

  return PRODUCT_PREFIX_TO_KEY[segments[0]!] ?? null;
}

/**
 * Resolve the destination dashboard path when switching from one project to
 * another:
 *
 * - On a product list, overview, or settings route
 *   (`/dashboard/:oldId/monitors`, `/incidents`, `/settings/labels`, ...),
 *   preserve the same route in the new project (`/dashboard/:newId/monitors`)
 *   unless that product is disabled/hidden in the new project.
 * - On a record-specific `:id` route (`/dashboard/:oldId/monitors/<uuid>/settings`,
 *   `/dashboard/:oldId/incidents/<uuid>`), fall back to that product's list
 *   page (`/dashboard/:newId/monitors`, `/dashboard/:newId/incidents`) so
 *   switching projects never lands on a 404 "record not found".
 * - Strip query strings and fragments so project-A filter IDs never leak into
 *   project B.
 * - On Home, `/ai/chat`, project-independent routes, or disabled products,
 *   fall back to `/dashboard/:newId`.
 */
export function resolveProjectSwitchRoutePath(input: {
  currentRoute: string;
  previousProjectId: string;
  selectedProjectId: string;
  disabledProducts?: ReadonlyArray<ProductKey> | undefined;
}): string {
  const homePath: string = `/dashboard/${input.selectedProjectId}`;
  const cleanPath: string = input.currentRoute
    .split("?")[0]!
    .split("#")[0]!
    .replace(/\/+$/, "");

  const previousPrefix: string = `/dashboard/${input.previousProjectId}/`;

  if (!cleanPath.startsWith(previousPrefix)) {
    return homePath;
  }

  const subPath: string = cleanPath.slice(previousPrefix.length);
  const segments: Array<string> = subPath
    .split("/")
    .filter((segment: string): boolean => {
      return segment.length > 0;
    });

  if (segments.length === 0) {
    return homePath;
  }

  // Home root and Ask AI forwarder route fall back cleanly to the new project's Home.
  if (
    (segments.length === 1 && segments[0] === "home") ||
    (segments[0] === "ai" && segments[1] === "chat")
  ) {
    return homePath;
  }

  // Fall back to Home when the target project hides or disables this product.
  if (input.disabledProducts && input.disabledProducts.length > 0) {
    const productKey: ProductKey | null = getProductKeyForSubPath(segments);

    if (productKey && input.disabledProducts.includes(productKey)) {
      return homePath;
    }
  }

  const firstRecordIndex: number = segments.findIndex(
    (segment: string): boolean => {
      return RECORD_ID_SEGMENT.test(segment);
    },
  );

  if (firstRecordIndex === -1) {
    return `${homePath}/${segments.join("/")}`;
  }

  if (firstRecordIndex === 0) {
    return homePath;
  }

  const rawParentPath: string = segments.slice(0, firstRecordIndex).join("/");
  const rewrittenParentPath: string =
    NON_LIST_RECORD_PARENT_REWRITES[rawParentPath] ?? rawParentPath;

  if (!rewrittenParentPath) {
    return homePath;
  }

  return `${homePath}/${rewrittenParentPath}`;
}

export interface ProjectSelectionNavigationDecision {
  /** Whether to navigate at all. False when the URL already carries this project. */
  shouldNavigate: boolean;
  /**
   * Whether the navigation must be a full document reload (forceNavigate).
   * Only true when switching between two DIFFERENT projects, where the reload
   * resets the state of mounted components still holding the old project's
   * data. A first selection in this document has no such stale state, so it
   * stays an in-app (SPA) navigation.
   */
  forceNavigate: boolean;
  /** The dashboard path to navigate to for this project. */
  routePath: string;
}

/**
 * Decide what should happen to the URL when a project is selected. Pure so the
 * select/switch matrix is unit-testable without a DOM or router:
 *
 * - URL already contains the project id → do nothing (deep-link reload case).
 * - URL belongs to no project at all (user profile, cross-project inboxes,
 *   invitations, on-call policies, logout) and this is not a switch between two
 *   projects → do nothing, so a deep link or reload of one of those pages is
 *   not bounced to the project home page.
 * - First selection in this document (login/auto-select) → plain SPA navigate.
 * - Switching from one project to a different one → forceNavigate (full
 *   reload) to reset every mounted component that still holds the old
 *   project's state.
 * - Re-selecting the same project → SPA navigate (nothing stale to reset).
 */
export function getProjectSelectionNavigationDecision(
  input: ProjectSelectionNavigationInput,
): ProjectSelectionNavigationDecision {
  const projectId: string = input.selectedProjectId || "";
  const routePath: string = "/dashboard/" + projectId;

  // No usable id — navigating to /dashboard/undefined would be worse than staying put.
  if (!projectId) {
    return {
      shouldNavigate: false,
      forceNavigate: false,
      routePath: routePath,
    };
  }

  if (input.currentRoute.includes(projectId)) {
    return {
      shouldNavigate: false,
      forceNavigate: false,
      routePath: routePath,
    };
  }

  const isSwitchingBetweenProjects: boolean = Boolean(
    input.previousProjectId && input.previousProjectId !== projectId,
  );

  /*
   * The user is on a page that belongs to no project, so there is no project
   * id in the URL for the check above to match. Selecting a project on boot --
   * the auto-select that runs on every login, reload and deep link -- must not
   * bounce them off it. This is what made a reload of, say, the passkey
   * settings page land on the project home page instead.
   *
   * An actual switch between two projects still navigates: forceNavigate is
   * how a mounted page holding the old project's data gets reset, and these
   * pages are no exception.
   */
  if (
    !isSwitchingBetweenProjects &&
    isProjectIndependentRoute(input.currentRoute)
  ) {
    return {
      shouldNavigate: false,
      forceNavigate: false,
      routePath: routePath,
    };
  }

  const targetRoutePath: string =
    isSwitchingBetweenProjects && input.previousProjectId
      ? resolveProjectSwitchRoutePath({
          currentRoute: input.currentRoute,
          previousProjectId: input.previousProjectId,
          selectedProjectId: projectId,
          disabledProducts: input.disabledProducts,
        })
      : routePath;

  return {
    shouldNavigate: true,
    forceNavigate: isSwitchingBetweenProjects,
    routePath: targetRoutePath,
  };
}

export interface ProjectIdLike {
  _id?: { toString: () => string } | string | undefined;
}

/**
 * Resolve a project from the user's loaded project list when the browser URL
 * moves into a different project's route (for example, opening an incident or
 * alert from a global cross-project inbox) without going through ProjectPicker.
 * Returns null when the URL carries no project id, already matches the
 * currently selected project, or refers to a project outside `projects`.
 */
export function getProjectToSyncFromUrl<T extends ProjectIdLike>(input: {
  urlProjectId: string | null;
  selectedProjectId: string | null;
  projects: ReadonlyArray<T>;
}): T | null {
  if (!input.urlProjectId) {
    return null;
  }

  if (
    input.selectedProjectId &&
    input.selectedProjectId === input.urlProjectId
  ) {
    return null;
  }

  const matched: T | undefined = input.projects.find((project: T): boolean => {
    return project?._id?.toString() === input.urlProjectId;
  });

  return matched || null;
}
