import PermissionUtil, { toPermissionsProjectId } from "../Permission";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";

/*
 * WHERE THE BROWSER GETS THE PERSON'S PERMISSION SNAPSHOTS FROM (#13705).
 *
 * An answer says which of the snapshots this browser keeps are out of date
 * by their hashes alone (Types/PermissionSnapshot says why: the snapshots
 * themselves made an answer's headers too big for the proxies in front of
 * OneUptime). This asks GET /api/permission-snapshot for them, and keeps
 * what it answers where the gates read it (PermissionUtil).
 *
 * One fetch at a time for what is asked, however many answers say the same:
 * a page's first reads all come back saying the project's snapshot changed,
 * and each waits for the one fetch the first of them started. A fetch of a
 * project's snapshot brings the person's global one too, so while any fetch
 * is under way, an answer about the global one alone waits for it. A fetch
 * that fails is not tried again for a while (FAILED_FETCH_PAUSE_IN_MS) -
 * the answers after it say the snapshot is out of date again, and the
 * first of them after the pause asks once more - so a server that cannot
 * answer it is not asked with every request a page makes.
 */

/*
 * What asks for the snapshots: the answer's body, or null when the server
 * did not give one. A project's id asks for the person's snapshot there
 * too.
 */
export type PermissionSnapshotFetcher = (
  projectId: string | null,
) => Promise<JSONObject | null>;

// The key of a fetch of the person's global snapshot alone.
const GLOBAL_ONLY: string = "";

const fetchesUnderWay: Map<string, Promise<void>> = new Map();

const failedAtInMs: Map<string, number> = new Map();

// A snapshot and its hash, as the answer holds them, or null when it holds none that can be kept.
function readSnapshotWithHash(
  value: JSONValue | undefined,
): { snapshot: JSONObject; hash: string } | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const snapshot: JSONValue | undefined = (value as JSONObject)["snapshot"];
  const hash: JSONValue | undefined = (value as JSONObject)["hash"];

  if (
    !snapshot ||
    typeof snapshot !== "object" ||
    Array.isArray(snapshot) ||
    typeof hash !== "string" ||
    !hash
  ) {
    return null;
  }

  return { snapshot: snapshot as JSONObject, hash };
}

export default class PermissionSnapshotRefresh {
  // How long a fetch that failed keeps another of the same from being tried.
  public static readonly FAILED_FETCH_PAUSE_IN_MS: number = 15 * 1000;

  /*
   * How long an answer that said a snapshot changed waits for it before it
   * reaches the page that asked. A page reads its gates as soon as its
   * answers land, so an answer waits for the snapshot it brought word of -
   * but never longer than this: the snapshot lands when it lands, and the
   * page draws again then (PermissionUtil.subscribeToSnapshots).
   */
  public static readonly LONGEST_WAIT_IN_MS: number = 5 * 1000;

  // How long the fetch itself may take.
  public static readonly FETCH_TIMEOUT_IN_MS: number = 20 * 1000;

  /*
   * Fetches the snapshots an answer said are out of date - the person's
   * global one, and with a project's id their snapshot there too - unless a
   * fetch under way brings them, or one failed a moment ago. What to wait
   * for, which never rejects; null for nothing.
   */
  public static refresh(data: {
    projectId: string | null;
    fetchSnapshots: PermissionSnapshotFetcher;
  }): Promise<void> | null {
    const projectId: string | null = data.projectId
      ? toPermissionsProjectId(data.projectId)
      : null;

    // A project's id that names no project asks for nothing at all.
    if (data.projectId && !projectId) {
      return null;
    }

    const key: string = projectId || GLOBAL_ONLY;

    const underWay: Promise<void> | undefined =
      projectId === null
        ? fetchesUnderWay.values().next().value
        : fetchesUnderWay.get(key);

    if (underWay) {
      return underWay;
    }

    const failedAt: number | undefined = failedAtInMs.get(key);

    if (
      failedAt !== undefined &&
      Date.now() - failedAt < PermissionSnapshotRefresh.FAILED_FETCH_PAUSE_IN_MS
    ) {
      return null;
    }

    const fetch: Promise<void> = PermissionSnapshotRefresh.fetchAndKeep(
      projectId,
      data.fetchSnapshots,
    ).finally(() => {
      fetchesUnderWay.delete(key);
    });

    fetchesUnderWay.set(key, fetch);

    return fetch;
  }

  /*
   * Keeps the snapshots an answer of GET /api/permission-snapshot holds,
   * each with its hash: the person's global one, and - when a project was
   * asked about - theirs there. A project snapshot is kept for the project
   * it names, and only when that is the project asked about. An answer that
   * says the person holds nothing in the project asked about forgets what
   * this browser kept for it, so no copy from before goes on offering what
   * the server would refuse. False when it is no answer of the route at
   * all.
   */
  public static keepAnswer(
    answer: JSONObject,
    projectId: string | null,
  ): boolean {
    // Not an answer of the route: a page a proxy answered with, say.
    if (!("globalPermissions" in answer) || !("projectPermissions" in answer)) {
      return false;
    }

    const global: { snapshot: JSONObject; hash: string } | null =
      readSnapshotWithHash(answer["globalPermissions"]);

    if (global) {
      PermissionUtil.setGlobalPermissions(
        global.snapshot as UserGlobalAccessPermission,
        { hash: global.hash },
      );
    }

    const askedProjectId: string | null = toPermissionsProjectId(projectId);

    if (!askedProjectId) {
      return true;
    }

    if (answer["projectPermissions"] === null) {
      PermissionUtil.clearProjectPermissions(askedProjectId);
      return true;
    }

    const project: { snapshot: JSONObject; hash: string } | null =
      readSnapshotWithHash(answer["projectPermissions"]);

    if (
      !project ||
      toPermissionsProjectId(
        project.snapshot["projectId"] as string | undefined,
      ) !== askedProjectId
    ) {
      return true;
    }

    PermissionUtil.setProjectPermissions(
      project.snapshot as UserTenantAccessPermission,
      { hash: project.hash },
    );

    return true;
  }

  /*
   * Waits for `refresh`, but no longer than `waitInMs`. Never rejects: what
   * waits is an answer the page asked for, which reaches it either way.
   */
  public static async waitAtMost(
    refresh: Promise<void>,
    waitInMs: number,
  ): Promise<void> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const longestWait: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        timer = setTimeout(resolve, waitInMs);
      },
    );

    try {
      await Promise.race([
        refresh.catch(() => {
          // A fetch that failed waits no more.
        }),
        longestWait,
      ]);
    } finally {
      clearTimeout(timer);
    }
  }

  // Resolves once every fetch under way has landed or failed.
  public static async settled(): Promise<void> {
    while (fetchesUnderWay.size > 0) {
      await Promise.all(Array.from(fetchesUnderWay.values()));
    }
  }

  // Forgets every fetch under way and every failure: a new page, or a test's.
  public static reset(): void {
    fetchesUnderWay.clear();
    failedAtInMs.clear();
  }

  private static async fetchAndKeep(
    projectId: string | null,
    fetchSnapshots: PermissionSnapshotFetcher,
  ): Promise<void> {
    const key: string = projectId || GLOBAL_ONLY;

    try {
      const answer: JSONObject | null = await fetchSnapshots(projectId);

      if (!answer || !PermissionSnapshotRefresh.keepAnswer(answer, projectId)) {
        failedAtInMs.set(key, Date.now());
        return;
      }

      failedAtInMs.delete(key);
    } catch {
      // Not kept: the next answer after the pause says so again, and it is asked for again.
      failedAtInMs.set(key, Date.now());
    }
  }
}
