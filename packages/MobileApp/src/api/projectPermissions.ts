import {
  readProjectPermissionRows,
  readProjectPermissionSnapshotRows,
  type ProjectPermissionRow,
} from "../oncall/globalOverrideAccess";

/*
 * The signed-in person's permission rows in each project, as the server
 * last said them.
 *
 * Every answer the server gives about a project (a request with its
 * `tenantid`) names the snapshot of the person's rows there by its hash, in
 * a `project-permissions-hash` header - the dashboard keeps the same
 * snapshot for its locks. The app never sends the hash that would let the
 * server leave the header out, so each answer carries it, and the API
 * client hands every one here. A hash other than the one the app holds
 * rows for is fetched: GET /api/permission-snapshot, with the project's
 * `tenantid`, answers the rows themselves with their hash (#13705: they
 * grow with every team the person is in, and once came in a header of
 * their own, `project-permissions`, which made an answer's headers too big
 * for the proxies in front of OneUptime). A server before that still sends
 * them in that header, and they are kept as they come.
 *
 * A screen that must not offer what the server would refuse reads them:
 * the cover sheet, before it lets anyone arrange cover for every policy
 * (oncall/globalOverrideAccess).
 *
 * This is what the app shows and offers, never what is allowed: the server
 * decides every request from its own copy. In memory only, like the SSO
 * denials: a fresh launch asks again, and signing out forgets it, so the
 * next person on the handset never sees the last one's rows.
 */

// Where the snapshot is fetched (Common/Types/PermissionSnapshot's route, under /api).
export const PERMISSION_SNAPSHOT_PATH: string = "/api/permission-snapshot";

// The header an answer names the snapshot of the person's rows in its project by.
export const PROJECT_PERMISSIONS_HASH_HEADER: string =
  "project-permissions-hash";

// The header a server before #13705 sends the snapshot itself in.
export const PROJECT_PERMISSIONS_HEADER: string = "project-permissions";

/*
 * How long a fetch of a project's snapshot that failed keeps another from
 * being tried: the answers after it name the snapshot again, and the first
 * of them after the pause asks once more - never with every request.
 */
export const FAILED_FETCH_PAUSE_IN_MS: number = 15 * 1000;

/*
 * What asks GET /api/permission-snapshot for the person's snapshot in a
 * project: the answer's body as the API client reads it.
 */
export type PermissionSnapshotFetcher = (projectId: string) => Promise<unknown>;

const headerByProjectId: Map<string, string> = new Map<string, string>();
const hashByProjectId: Map<string, string> = new Map<string, string>();
const rowsByProjectId: Map<string, Array<ProjectPermissionRow>> = new Map<
  string,
  Array<ProjectPermissionRow>
>();
const fetchesUnderWay: Map<string, Promise<void>> = new Map<
  string,
  Promise<void>
>();
const failedAtByProjectId: Map<string, number> = new Map<string, number>();

/*
 * Moves on with every sign-out: a fetch the last person started that lands
 * after it keeps nothing.
 */
let generation: number = 0;

type Listener = () => void;
let listeners: Array<Listener> = [];

function notify(): void {
  for (const listener of listeners) {
    listener();
  }
}

function toProjectKey(projectId: string | null | undefined): string {
  return (projectId || "").trim().toLowerCase();
}

/*
 * A response header by name, whatever its casing: AxiosHeaders has a
 * case-insensitive get(), and a plain object (a test's, an adapter's) is
 * scanned.
 */
export function readResponseHeader(
  headers: unknown,
  name: string,
): string | null {
  if (!headers || typeof headers !== "object") {
    return null;
  }

  const getter: unknown = (headers as { get?: unknown }).get;

  if (typeof getter === "function") {
    const value: unknown = (getter as (headerName: string) => unknown).call(
      headers,
      name,
    );

    return typeof value === "string" ? value : null;
  }

  for (const key of Object.keys(headers as Record<string, unknown>)) {
    if (key.toLowerCase() === name.toLowerCase()) {
      const value: unknown = (headers as Record<string, unknown>)[key];

      return typeof value === "string" ? value : null;
    }
  }

  return null;
}

/*
 * What an answer of GET /api/permission-snapshot says of the person's rows
 * in `projectKey`: the rows with their hash; "none" when it says they hold
 * nothing there; null when it says nothing that can be read.
 */
export function readPermissionSnapshotAnswer(
  answer: unknown,
  projectKey: string,
): { rows: Array<ProjectPermissionRow>; hash: string } | "none" | null {
  if (!answer || typeof answer !== "object" || Array.isArray(answer)) {
    return null;
  }

  const project: unknown = (answer as Record<string, unknown>)[
    "projectPermissions"
  ];

  if (project === null) {
    return "none";
  }

  if (!project || typeof project !== "object" || Array.isArray(project)) {
    return null;
  }

  const hash: unknown = (project as Record<string, unknown>)["hash"];

  if (typeof hash !== "string" || !hash.trim()) {
    return null;
  }

  const rows: Array<ProjectPermissionRow> | null =
    readProjectPermissionSnapshotRows(
      (project as Record<string, unknown>)["snapshot"],
      projectKey,
    );

  return rows ? { rows, hash: hash.trim() } : null;
}

// Keeps the rows a server before #13705 sent in the answer's own header.
function keepRowsFromHeader(key: string, header: string): void {
  // The same snapshot again - every answer carries it - changes nothing.
  if (headerByProjectId.get(key) === header) {
    return;
  }

  const rows: Array<ProjectPermissionRow> | null = readProjectPermissionRows(
    header,
    key,
  );

  if (!rows) {
    return;
  }

  headerByProjectId.set(key, header);
  hashByProjectId.delete(key);
  rowsByProjectId.set(key, rows);
  notify();
}

async function fetchAndKeep(
  key: string,
  fetchSnapshot: PermissionSnapshotFetcher,
): Promise<void> {
  const startedIn: number = generation;

  let said: { rows: Array<ProjectPermissionRow>; hash: string } | "none" | null;

  try {
    said = readPermissionSnapshotAnswer(await fetchSnapshot(key), key);
  } catch {
    said = null;
  }

  // Signed out while it was on its way: the next person's are their own.
  if (startedIn !== generation) {
    return;
  }

  if (said === null) {
    failedAtByProjectId.set(key, Date.now());
    return;
  }

  failedAtByProjectId.delete(key);
  headerByProjectId.delete(key);

  if (said === "none") {
    hashByProjectId.delete(key);

    if (rowsByProjectId.delete(key)) {
      notify();
    }

    return;
  }

  hashByProjectId.set(key, said.hash);
  rowsByProjectId.set(key, said.rows);
  notify();
}

/*
 * Keeps what an answer about `projectId` says of the person's rows there:
 * the rows themselves from a server before #13705; from any other, a hash
 * of rows the app does not hold, which `fetchSnapshot` fetches - once, for
 * all the answers that name it while it is on its way, and not again for a
 * while once it fails. An answer without either, or with one that cannot
 * be read, leaves what was kept: it says nothing new.
 */
export function recordProjectPermissions(
  projectId: string,
  headers: unknown,
  fetchSnapshot?: PermissionSnapshotFetcher | undefined,
): void {
  const key: string = toProjectKey(projectId);

  if (!key) {
    return;
  }

  const header: string | null = readResponseHeader(
    headers,
    PROJECT_PERMISSIONS_HEADER,
  );

  if (header !== null) {
    keepRowsFromHeader(key, header);
    return;
  }

  const hash: string = (
    readResponseHeader(headers, PROJECT_PERMISSIONS_HASH_HEADER) || ""
  ).trim();

  if (
    !hash ||
    !fetchSnapshot ||
    hashByProjectId.get(key) === hash ||
    fetchesUnderWay.has(key)
  ) {
    return;
  }

  const failedAt: number | undefined = failedAtByProjectId.get(key);

  if (
    failedAt !== undefined &&
    Date.now() - failedAt < FAILED_FETCH_PAUSE_IN_MS
  ) {
    return;
  }

  const fetching: Promise<void> = fetchAndKeep(key, fetchSnapshot).finally(
    () => {
      // Unless a sign-out forgot it, and a fetch for the next person took its place.
      if (fetchesUnderWay.get(key) === fetching) {
        fetchesUnderWay.delete(key);
      }
    },
  );

  fetchesUnderWay.set(key, fetching);
}

// Resolves once every fetch on its way has landed or failed.
export async function permissionSnapshotFetchesSettled(): Promise<void> {
  while (fetchesUnderWay.size > 0) {
    await Promise.all(Array.from(fetchesUnderWay.values()));
  }
}

/*
 * The person's rows in `projectId`, or null before the server has said. The
 * same array until they change, so a screen can subscribe to it.
 */
export function getProjectPermissionRows(
  projectId: string | null | undefined,
): Array<ProjectPermissionRow> | null {
  return rowsByProjectId.get(toProjectKey(projectId)) ?? null;
}

// Forgets every project's rows: on signing out.
export function clearAllProjectPermissions(): void {
  generation++;
  fetchesUnderWay.clear();
  failedAtByProjectId.clear();
  hashByProjectId.clear();

  if (rowsByProjectId.size === 0 && headerByProjectId.size === 0) {
    return;
  }

  rowsByProjectId.clear();
  headerByProjectId.clear();
  notify();
}

/** Subscribe to changes. Returns an unsubscribe function. */
export function subscribeToProjectPermissions(listener: Listener): () => void {
  listeners.push(listener);

  return (): void => {
    listeners = listeners.filter((candidate: Listener): boolean => {
      return candidate !== listener;
    });
  };
}
