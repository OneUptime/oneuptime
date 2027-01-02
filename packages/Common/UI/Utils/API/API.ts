import GlobalEvents from "../GlobalEvents";
import LocalStorage from "../LocalStorage";
import { Logger } from "../Logger";
import Navigation from "../Navigation";
import PermissionUtil, { toPermissionsProjectId } from "../Permission";
import SessionEndReturn from "../SessionEndReturn";
import User from "../User";
import UserActivity from "../UserActivity";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Headers from "../../../Types/API/Headers";
import Hostname from "../../../Types/API/Hostname";
import Protocol from "../../../Types/API/Protocol";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import Dictionary from "../../../Types/Dictionary";
import APIException from "../../../Types/Exception/ApiException";
import {
  isEmptyErrorPhrase,
  isErrorPage,
  isTooLargePhrase,
} from "../../../Types/Exception/ErrorMessageRule";
import Exception from "../../../Types/Exception/Exception";
import ProjectBlockedException from "../../../Types/Exception/ProjectBlockedException";
import SessionEndedException from "../../../Types/Exception/SessionEndedException";
import ReauthenticationRequiredException from "../../../Types/Exception/ReauthenticationRequiredException";
import UnreadableAnswerException from "../../../Types/Exception/UnreadableAnswerException";
import {
  getServerMessageWithReference,
  getUnexplainedServerErrorMessage,
  readErrorReference,
  readUnexplainedError,
  SERVER_DOWN_MESSAGE,
  UNEXPLAINED_ERROR_MESSAGES,
} from "../../../Types/Exception/UnexplainedError";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import {
  GLOBAL_PERMISSIONS_HASH_HEADER,
  GLOBAL_PERMISSIONS_HEADER,
  PERMISSION_SNAPSHOT_ROUTE,
  PROJECT_PERMISSIONS_HASH_HEADER,
  PROJECT_PERMISSIONS_HEADER,
} from "../../../Types/PermissionSnapshot";
import {
  INACTIVE_FOR_IN_SECONDS_FIELD,
  LONGEST_INACTIVITY_FIELD,
  ReportedInactivity,
  REPORTS_ACTIVITY_WHILE_IN_USE_FIELD,
  SessionEndReason,
} from "../../../Types/UserSession/SessionLength";
import API, { APIFetchOptions, AuthRetryContext } from "../../../Utils/API";
import type AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import type BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { APP_API_URL, IDENTITY_URL } from "../../Config";
import { getErrorReader, registerPageErrorReader } from "../ErrorReader";
import BlockedProject from "../BlockedProject";
import Reauthentication from "../Reauthentication";
import PermissionSnapshotRefresh from "./PermissionSnapshotRefresh";
import RequestsInFlight from "./RequestsInFlight";

/*
 * One in-flight refresh per session, shared by every caller in this tab: the
 * dashboard's BaseAPI, any subclass that inherits its refresh, and callers of
 * refreshSession() that are not going through a request at all (raw fetch,
 * navigations, the realtime socket). Keyed by session name rather than kept on
 * `this`, because a static field read through `this` gives every subclass its
 * own slot, and two slots for one session means two refreshes racing with the
 * same rotating refresh token.
 */
const inFlightSessionRefreshes: Map<string, Promise<boolean>> = new Map();

/*
 * Why the server ended this tab's session, once it has said so (a renewal
 * answered with SessionEndedException): every request that fails after it
 * sends the browser to the same sign-in page, which says why. Kept here, not
 * on the class, for the reason above.
 */
const sessionEnd: { reason: SessionEndReason | null } = { reason: null };

// The session name of the Dashboard's and the Admin Dashboard's sign-in.
const DASHBOARD_SESSION_NAME: string = "dashboard";

/*
 * What fetch() throws, as a TypeError, when a request gets no answer at all:
 * Chrome's, Firefox's and Safari's words for it.
 */
const FETCH_FAILED_MESSAGES: ReadonlyArray<string> = [
  "Failed to fetch",
  "NetworkError when attempting to fetch resource.",
  "Load failed",
  "Network request failed",
];

/*
 * Besides a 502 and a 504, the statuses a gateway in front of OneUptime
 * answers for a server it could not reach: a load balancer's or an
 * ingress's 503 while no app is running, and Cloudflare's 520 to 524 (the
 * origin answered nothing it could use, refused, timed out) and 530.
 */
const GATEWAY_DOWN_STATUSES: ReadonlyArray<number> = [
  503, 520, 521, 522, 523, 524, 530,
];

/*
 * A part of a path that is "." or "..", and a dot or a slash percent-encoded,
 * however many times over: what a path is resolved by, and what no id and no
 * name in a route of ours holds.
 */
const PATH_STEP: RegExp = /(?:^|\/)\.{1,2}(?:\/|$)|%(?:25)*2[ef]/i;

// Where a route's text stops being its path: the query, or the fragment.
const PATH_END: RegExp = /[?#]/;

// Text with something in it: what a renewal's answer names its tokens with.
function isUsableText(value: unknown): boolean {
  return typeof value === "string" && value.trim().length > 0;
}

class BaseAPI extends API {
  /*
   * A refresh another tab finished this recently is one this tab can reuse:
   * tabs share cookies, so its new access token is already ours. Comfortably
   * longer than a refresh round trip, far shorter than the token lifetime.
   */
  public static readonly RECENT_SESSION_REFRESH_WINDOW_IN_MS: number =
    15 * 1000;

  public constructor(protocol: Protocol, hostname: Hostname, route?: Route) {
    super(protocol, hostname, route);
  }

  public static fromURL(url: URL): BaseAPI {
    return new BaseAPI(url.protocol, url.hostname, url.route);
  }

  /*
   * Each request, as it leaves, is handed to whoever watches the page's
   * requests (RequestsInFlight): a dashboard's auto-refresh waits for the
   * reads its last round sent before it sends the next (#12438). get, post
   * and the rest send through here, and so do ModelAPI and AnalyticsModelAPI.
   *
   * A request whose route would reach another one is not sent
   * (reachesAnotherRoute). The id in it names no record, so it is answered
   * as the server answers for a record that is not there, which every page
   * has its own words for.
   */
  public static override async fetch<
    T extends
      | JSONObject
      | JSONArray
      | BaseModel
      | Array<BaseModel>
      | AnalyticsBaseModel
      | Array<AnalyticsBaseModel>,
  >(options: APIFetchOptions): Promise<HTTPResponse<T> | HTTPErrorResponse> {
    if (BaseAPI.reachesAnotherRoute(options.url)) {
      return new HTTPErrorResponse(404, { message: "Not found." }, {});
    }

    const request: Promise<HTTPResponse<T> | HTTPErrorResponse> =
      super.fetch<T>(options);

    RequestsInFlight.add(request);

    return await request;
  }

  /*
   * Whether a request's route leads somewhere else than where its page wrote
   * it to. A page puts ids from its address into its routes, and a link can
   * hold any text in their place. The browser, and the ingress behind it,
   * resolve a path's steps before picking who answers it, and a "?" in the
   * middle of it cuts off the rest - so such a text would send the request,
   * with the person's session, to a route the link chose. Encoding the id
   * would not help: the ingress decodes the path first.
   */
  private static reachesAnotherRoute(url: URL | undefined): boolean {
    const route: string = url?.route?.toString() || "";
    const path: string = route.split(PATH_END, 1)[0] || "";

    return PATH_STEP.test(path) || route.lastIndexOf("/") > path.length;
  }

  /*
   * What an answer says about the person's permission snapshots
   * (Common/UI/Utils/Permission says where they are kept). It names, by
   * its hash alone, each snapshot of theirs that changed: their global
   * one, and theirs in the project its request's tenantid named
   * (Types/PermissionSnapshot, #13705). Those this browser does not keep
   * at that hash are fetched (PermissionSnapshotRefresh), and the answer
   * waits for them - a short while at most - so the page that asked reads
   * its gates by them as it draws. A server before #13705 sends the
   * snapshots themselves, and they are kept as they come: a project's for
   * the project it names, with the hash sent beside it, whichever tab's
   * request it answered. A hash is kept only with its snapshot. Nothing
   * here ever fails the request the answer came on.
   */
  protected static override async onResponseSuccessHeaders(
    headers: Dictionary<string>,
    requestHeaders?: Dictionary<string> | undefined,
  ): Promise<Dictionary<string>> {
    let refresh: Promise<void> | null = null;

    try {
      refresh = BaseAPI.keepPermissionsHeaders(headers, requestHeaders);
    } catch {
      // Not kept: the server says so again with the next answer.
    }

    if (refresh) {
      await PermissionSnapshotRefresh.waitAtMost(
        refresh,
        PermissionSnapshotRefresh.LONGEST_WAIT_IN_MS,
      );
    }

    return headers;
  }

  // Keeps what an answer's headers say, and returns the fetch it started or joined, if any.
  private static keepPermissionsHeaders(
    headers: Dictionary<string>,
    requestHeaders: Dictionary<string> | undefined,
  ): Promise<void> | null {
    if (!headers) {
      return null;
    }

    const globalPermissionsHeader: string | undefined =
      headers[GLOBAL_PERMISSIONS_HEADER];

    if (globalPermissionsHeader) {
      const globalPermissions: UserGlobalAccessPermission | null =
        BaseAPI.readPermissionsHeader<UserGlobalAccessPermission>(
          globalPermissionsHeader,
        );

      if (globalPermissions) {
        PermissionUtil.setGlobalPermissions(globalPermissions, {
          hash: headers[GLOBAL_PERMISSIONS_HASH_HEADER],
        });
      }
    }

    const projectPermissionsHeader: string | undefined =
      headers[PROJECT_PERMISSIONS_HEADER];

    if (projectPermissionsHeader) {
      const projectPermissions: UserTenantAccessPermission | null =
        BaseAPI.readPermissionsHeader<UserTenantAccessPermission>(
          projectPermissionsHeader,
        );

      if (projectPermissions) {
        PermissionUtil.setProjectPermissions(projectPermissions, {
          hash: headers[PROJECT_PERMISSIONS_HASH_HEADER],
        });
      }
    }

    const projectId: string | null = toPermissionsProjectId(
      BaseAPI.getTenantIdHeader(requestHeaders),
    );

    const isProjectSnapshotChanged: boolean = Boolean(
      !projectPermissionsHeader &&
        projectId &&
        BaseAPI.isChangedHash(
          headers[PROJECT_PERMISSIONS_HASH_HEADER],
          PermissionUtil.getProjectPermissionsHash(projectId),
        ),
    );

    const isGlobalSnapshotChanged: boolean = Boolean(
      !globalPermissionsHeader &&
        BaseAPI.isChangedHash(
          headers[GLOBAL_PERMISSIONS_HASH_HEADER],
          PermissionUtil.getGlobalPermissionsHash(),
        ),
    );

    if (!isProjectSnapshotChanged && !isGlobalSnapshotChanged) {
      return null;
    }

    // A project's snapshot is fetched with the global one: one request for both.
    return PermissionSnapshotRefresh.refresh({
      projectId: isProjectSnapshotChanged ? projectId : null,
      fetchSnapshots: BaseAPI.fetchPermissionSnapshots,
    });
  }

  // Whether an answer's hash names a snapshot other than the one this browser keeps.
  private static isChangedHash(
    answeredHash: string | undefined,
    keptHash: string | null,
  ): boolean {
    return (
      typeof answeredHash === "string" &&
      answeredHash.trim().length > 0 &&
      answeredHash.trim() !== keptHash
    );
  }

  /*
   * GET /api/permission-snapshot: the person's global snapshot and, for a
   * project, theirs there too - the answer's body, or null when there was
   * none to read. Sent through API's own fetch, around this class: its
   * answer carries the snapshots in its body, so it must not wait for a
   * fetch of them as an answer does here - for itself.
   */
  private static async fetchPermissionSnapshots(
    projectId: string | null,
  ): Promise<JSONObject | null> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          PERMISSION_SNAPSHOT_ROUTE,
        ),
        headers: projectId ? { tenantid: projectId } : {},
        options: {
          timeout: PermissionSnapshotRefresh.FETCH_TIMEOUT_IN_MS,
        },
      });

    // A page a proxy answered with is no answer of the route.
    if (
      response instanceof HTTPErrorResponse ||
      !response.isSuccess() ||
      response.isText
    ) {
      return null;
    }

    const answer: unknown = response.data;

    return answer && typeof answer === "object" && !Array.isArray(answer)
      ? (answer as JSONObject)
      : null;
  }

  // A permission header's snapshot, or null when it is not one.
  private static readPermissionsHeader<T extends JSONObject>(
    value: string,
  ): T | null {
    try {
      const snapshot: JSONObject = JSONFunctions.deserialize(
        JSONFunctions.parseJSONObject(value),
      );

      return snapshot && typeof snapshot === "object" ? (snapshot as T) : null;
    } catch {
      return null;
    }
  }

  /*
   * What the request tells the server about the snapshots this browser
   * keeps: the hash of the person's global one, and the hash of the one for
   * the project the request is about - the project its tenantid header
   * names, which is not always the project the tab shows (My On-Call
   * Policies asks every project of the person in turn). A request about no
   * project sends no project hash. The server then sends a snapshot again
   * only when it changed.
   */
  protected static override getHeaders(requestHeaders?: Headers): Headers {
    let defaultHeaders: Headers = this.getDefaultHeaders();

    defaultHeaders = {
      ...defaultHeaders,
      ...BaseAPI.getPermissionsHashHeaders(requestHeaders),
    };

    return defaultHeaders;
  }

  /*
   * The hashes are only a saving - the server sends a snapshot it is not
   * told the browser has - so a request goes out without them rather than
   * not at all.
   */
  private static getPermissionsHashHeaders(
    requestHeaders: Headers | undefined,
  ): Headers {
    const headers: Headers = {};

    try {
      const globalPermissionsHash: string | null =
        PermissionUtil.getGlobalPermissionsHash();

      if (globalPermissionsHash) {
        headers["global-permissions-hash"] = globalPermissionsHash;
      }

      const tenantId: string | null = BaseAPI.getTenantIdHeader(requestHeaders);

      const projectPermissionsHash: string | null = tenantId
        ? PermissionUtil.getProjectPermissionsHash(tenantId)
        : null;

      if (projectPermissionsHash) {
        headers["project-permissions-hash"] = projectPermissionsHash;
      }
    } catch {
      // Sent without them: the server answers with the snapshots instead.
    }

    return headers;
  }

  // The project a request names in its tenantid header, whatever its case.
  private static getTenantIdHeader(
    requestHeaders: Headers | undefined,
  ): string | null {
    if (!requestHeaders) {
      return null;
    }

    for (const name of Object.keys(requestHeaders)) {
      if (name.toLowerCase() !== "tenantid") {
        continue;
      }

      const value: unknown = requestHeaders[name];

      if (typeof value === "string" && value.trim()) {
        return value.trim();
      }
    }

    return null;
  }

  /*
   * Signs the person out, and resolves once the server has answered the
   * sign-out or the wait for it is over (User.logout). Never rejects. A
   * client whose 401 ends no session of a person's says so (a status page's
   * signs its reader out, a form page signs nobody out). A session that
   * ended this way goes to the sign-in page, never to an identity
   * provider's sign-out: only the person's own Sign Out does that.
   */
  protected static async logoutUser(): Promise<void> {
    await User.logout();
  }

  /*
   * Opens `route` once the sign-out has settled (issue #9508): the page
   * change would otherwise cancel it in Firefox, and leave the session's
   * cookies behind. A sign-out that failed still ends on the sign-in page.
   */
  private static async navigateOnceSignedOut(
    signingOut: Promise<void>,
    route: Route,
  ): Promise<void> {
    try {
      await signingOut;
    } catch {
      // Nothing to wait for any more.
    }

    try {
      Navigation.navigate(route, { forceNavigate: true });
    } catch (err) {
      Logger.error(err as Error);
    }
  }

  public static override handleError(
    error: HTTPErrorResponse | APIException,
  ): HTTPErrorResponse | APIException {
    /*
     * 405 Status - Tenant not found. If Project was deleted.
     * 401 Status - User is not logged in.
     * 403 Status - Forbidden. If the IP address is not whitelisted (for example).
     */
    if (
      error instanceof HTTPErrorResponse &&
      (error.statusCode === 401 || error.statusCode === 405)
    ) {
      const loginRoute: Route = this.getLoginRoute();

      /*
       * A person's session ended (401): the sign-in page says why when the
       * server said why - its length or its idle timeout - and the page
       * they were on waits for them to sign in again (SessionEndReturn).
       * Remembered before logoutUser forgets who they were.
       */
      const isUserSessionEnd: boolean =
        error.statusCode === 401 && this.isUserSession();

      if (isUserSessionEnd) {
        const reason: SessionEndReason | null = SessionEndedException.getReason(
          error.message,
        );

        if (reason) {
          sessionEnd.reason = reason;
        }

        const userId: string = User.getUserId().toString();

        if (userId) {
          SessionEndReturn.rememberCurrentPage(userId);
        } else {
          SessionEndReturn.rememberSignedOutCurrentPage();
        }
      }

      /*
       * Signed out on the server first, and only then sent to the sign-in
       * page (navigateOnceSignedOut). Wrapped, as a client may still answer
       * logoutUser with nothing.
       */
      const signingOut: Promise<void> = Promise.resolve(this.logoutUser());

      /*
       * Already there: a forced navigation would reload the login page, whose
       * requests would fail the same way and reload it again.
       */
      if (Navigation.getCurrentRoute().toString() === loginRoute.toString()) {
        return error;
      }

      const signInRoute: Route = Navigation.getQueryStringByName("token")
        ? loginRoute.addRouteParam("sso", "true")
        : isUserSessionEnd
          ? SessionEndReturn.getSignInRoute(loginRoute, sessionEnd.reason)
          : loginRoute;

      void BaseAPI.navigateOnceSignedOut(signingOut, signInRoute);
    }

    /*
     * A project a master admin blocked answers every request for it with a
     * 403 that says so (ProjectBlockedException). Not the Forbidden page:
     * the browser remembers the project, so it would send the person back
     * there on every visit, even with other projects to open. The app shows
     * the project's own notice instead (BlockedProject.REFUSED_EVENT), and its
     * project picker still switches to the others.
     */
    if (
      error instanceof HTTPErrorResponse &&
      error.statusCode === 403 &&
      ProjectBlockedException.isException(error.message)
    ) {
      GlobalEvents.dispatchEvent(BlockedProject.REFUSED_EVENT);
      return error;
    }

    if (
      error instanceof HTTPErrorResponse &&
      error.statusCode === 403 &&
      Navigation.getCurrentRoute().toString() !==
        this.getForbiddenRoute().toString()
    ) {
      Navigation.navigate(this.getForbiddenRoute(), { forceNavigate: true });
    }

    return error;
  }

  /*
   * A refresh that got no answer at all (network down, identity unreachable)
   * rejects here rather than resolving false: the request that asked for it
   * then fails with that transport error, instead of logging the user out
   * over a blip.
   */
  protected static override async tryRefreshAuth(
    _context: AuthRetryContext,
  ): Promise<boolean> {
    return await this.refreshSessionOrThrow();
  }

  /*
   * A change to how the person signs in, refused until their session
   * confirms it's theirs (#10155): the prompt the app mounted asks them
   * (Utils/Reauthentication), and the request is sent again once they have.
   * Only a person's own sign-in can confirm, so a status page's and a public
   * dashboard's clients never ask.
   */
  protected static override async tryReauthenticate(
    context: AuthRetryContext,
  ): Promise<boolean> {
    if (!this.isUserSession()) {
      return false;
    }

    // What the refusal is for, so the prompt says what the person is about to do.
    return await Reauthentication.ask(
      ReauthenticationRequiredException.getPurpose(context.error.data),
    );
  }

  /*
   * Where this client's session is refreshed, or null when it has no session
   * that can be (a public dashboard, a status page with no id yet).
   */
  protected static getRefreshSessionUrl(): URL | null {
    return URL.fromString(IDENTITY_URL.toString()).addRoute("/refresh-token");
  }

  /*
   * Whether a 200 to the renewal (getRefreshSessionUrl) is the server's
   * answer to one: POST /identity/refresh-token answers with the session's
   * new access token and refresh token (Identity/API/Authentication.ts)
   * beside the cookies it sets. A client that renews elsewhere says what
   * its server answers (the status page's API).
   */
  protected static isSessionRenewalAnswer(data: unknown): boolean {
    if (!data || typeof data !== "object" || Array.isArray(data)) {
      return false;
    }

    const answer: Record<string, unknown> = data as Record<string, unknown>;

    return (
      isUsableText(answer["accessToken"]) &&
      isUsableText(answer["refreshToken"])
    );
  }

  // Names the session for the in-tab single flight, the cross-tab lock and the "recently refreshed" marker.
  protected static getSessionName(): string {
    return DASHBOARD_SESSION_NAME;
  }

  /*
   * Whether this client's session is a person's sign-in to OneUptime - the
   * Dashboard's and the Admin Dashboard's - rather than a status page's or
   * a public dashboard's, which have sessions of their own or none.
   */
  protected static isUserSession(): boolean {
    return (
      this.getSessionName() === DASHBOARD_SESSION_NAME &&
      this.getRefreshSessionUrl() !== null
    );
  }

  /*
   * What a renewal of this client's session at `nowMs` tells the server: on
   * the Dashboard and the Admin Dashboard, how long their person has not
   * used OneUptime (UserActivity), which the server's idle timeout is
   * counted from, and the longest time they went without since the last
   * renewal, when one was kept - a browser closed, a computer asleep - which
   * ends the session when it reached the idle timeout (issue #6789). And,
   * on a page that renews while its person uses it (UserActivity installed
   * with reportActivity), that it does, which lets the server record an
   * idle timeout soon after it ran out (issue #8188). Nothing on a page
   * that does not notice activity.
   */
  protected static getRefreshSessionData(
    nowMs: number = Date.now(),
  ): JSONObject | undefined {
    if (!this.isUserSession()) {
      return undefined;
    }

    const inactiveForInSeconds: number | null =
      UserActivity.getInactiveForInSeconds(nowMs);

    if (inactiveForInSeconds === null) {
      return undefined;
    }

    const data: JSONObject = {
      [INACTIVE_FOR_IN_SECONDS_FIELD]: inactiveForInSeconds,
    };

    if (UserActivity.isReportingActivityWhileInUse()) {
      data[REPORTS_ACTIVITY_WHILE_IN_USE_FIELD] = true;
    }

    const longestInactivity: ReportedInactivity | null =
      UserActivity.getLongestInactivity(nowMs);

    if (longestInactivity) {
      data[LONGEST_INACTIVITY_FIELD] = {
        forSeconds: longestInactivity.forSeconds,
        endedSecondsAgo: longestInactivity.endedSecondsAgo,
      };
    }

    return data;
  }

  /*
   * A renewal that said `data` (getRefreshSessionData) at `reportedAtMs`
   * went through: the time without use it reported is the server's now,
   * and the next renewal says only what came after; and the server has
   * heard of the activity it reported, which every tab counts the next
   * report from (UserActivity.noteActivityReported).
   */
  protected static onRefreshSessionDataSent(
    reportedAtMs: number,
    data: JSONObject,
  ): void {
    if (!this.isUserSession()) {
      return;
    }

    UserActivity.forgetInactivityReportedBy(reportedAtMs);

    const inactiveForInSeconds: unknown = data[INACTIVE_FOR_IN_SECONDS_FIELD];

    if (
      typeof inactiveForInSeconds === "number" &&
      Number.isFinite(inactiveForInSeconds)
    ) {
      UserActivity.noteActivityReported(
        reportedAtMs - inactiveForInSeconds * 1000,
      );
    }
  }

  /*
   * Tells the server, by a renewal, that the person is using OneUptime
   * (issue #8188): what the Dashboard and the Admin Dashboard hand
   * UserActivity as its reportActivity, which asks while their person uses
   * the page, once the server's record of their activity is getting old.
   * A renewal another tab made a moment ago is shared, as always; one the
   * server refuses - the idle timeout ran out while the computer slept -
   * sends the person to sign in, saying why, as any request's would. Only
   * for a person's sign-in to OneUptime, and only while they are signed
   * in. Never throws: a renewal that got no answer is asked for again at
   * the next activity a minute later.
   */
  public static reportActivityWhileInUse(): Promise<boolean> {
    if (!this.isUserSession() || !User.isLoggedIn()) {
      return Promise.resolve(false);
    }

    return this.refreshSession();
  }

  // Forgets why a session ended. For tests.
  public static resetSessionEndForTests(): void {
    sessionEnd.reason = null;
  }

  /*
   * Refresh the session now, and say whether it worked.
   *
   * Requests made through this class already do this for themselves when they
   * come back 401. This is for the paths that cannot: a raw fetch() (binary
   * responses), a navigation or new tab pointed at an authenticated route, the
   * realtime socket's handshake. Those call it before (or after) and carry on.
   *
   * Concurrent callers share one refresh, in this tab and across tabs. The
   * server rotates the refresh token on every use. Refreshes with the same
   * token are given the same new one, but a token whose successor has been
   * used no longer matches a session: that refresh gets a 401 and a response
   * that clears every session cookie, which signs the person out in every
   * tab. The refresh therefore runs under a cross-tab lock, and a tab that
   * gets the lock just after another tab refreshed reuses that result instead
   * of refreshing again.
   */
  public static async refreshSession(): Promise<boolean> {
    try {
      return await this.refreshSessionOrThrow();
    } catch {
      // No answer at all; callers outside a request just carry on.
      return false;
    }
  }

  private static async refreshSessionOrThrow(): Promise<boolean> {
    const refreshUrl: URL | null = this.getRefreshSessionUrl();

    if (!refreshUrl) {
      return false;
    }

    const sessionName: string = this.getSessionName();

    const inFlight: Promise<boolean> | undefined =
      inFlightSessionRefreshes.get(sessionName);

    if (inFlight) {
      return await inFlight;
    }

    const refresh: Promise<boolean> = this.runWithSessionLock(
      sessionName,
      async (): Promise<boolean> => {
        if (this.wasSessionRefreshedRecently(sessionName)) {
          return true;
        }

        const reportedAtMs: number = Date.now();

        const refreshData: JSONObject | undefined =
          this.getRefreshSessionData(reportedAtMs);

        const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await super.fetch<JSONObject>({
            method: HTTPMethod.POST,
            url: refreshUrl,
            ...(refreshData ? { data: refreshData } : {}),
            options: {
              skipAuthRefresh: true,
              hasAttemptedAuthRefresh: true,
              /*
               * A refresh that fails because the identity service is
               * restarting is not a dead session, and treating it as one logs
               * the user out. Retry what a retry can fix; a 401 is final.
               */
              retries: 2,
              exponentialBackoff: true,
              retryOnlyOnRetryableErrors: true,
            },
          });

        /*
         * A 200 that is not the server's answer to a renewal (issue
         * #8838): a proxy, a captive portal or an error page answering
         * 200 renewed nothing - the server sets the session's cookies with
         * the answer it writes, which says so - so it is a renewal that
         * got no answer, as above: the request that needed it rejects
         * instead of being replayed on cookies that did not change, and
         * nothing is marked refreshed for the other tabs, nor noted as
         * reported, nor the time without use it carried forgotten.
         */
        if (
          result instanceof HTTPResponse &&
          result.isSuccess() &&
          !this.isSessionRenewalAnswer(result.data)
        ) {
          throw new APIException(
            `Request failed to ${refreshUrl.toString()}. The answer was not a renewed session.`,
          );
        }

        const refreshed: boolean =
          result instanceof HTTPResponse && result.isSuccess();

        if (refreshed) {
          this.markSessionRefreshed(sessionName);

          if (refreshData) {
            this.onRefreshSessionDataSent(reportedAtMs, refreshData);
          }
        }

        return refreshed;
      },
    ).finally(() => {
      inFlightSessionRefreshes.delete(sessionName);
    });

    inFlightSessionRefreshes.set(sessionName, refresh);

    return await refresh;
  }

  private static getSessionRefreshedAtKey(sessionName: string): string {
    return `session-refreshed-at:${sessionName}`;
  }

  private static wasSessionRefreshedRecently(sessionName: string): boolean {
    try {
      const refreshedAt: number = Number(
        LocalStorage.getItem(this.getSessionRefreshedAtKey(sessionName)),
      );

      if (!refreshedAt) {
        return false;
      }

      const ageInMs: number = Date.now() - refreshedAt;

      return (
        ageInMs >= 0 && ageInMs < BaseAPI.RECENT_SESSION_REFRESH_WINDOW_IN_MS
      );
    } catch {
      // Storage can be unavailable (privacy modes); then every tab refreshes.
      return false;
    }
  }

  private static markSessionRefreshed(sessionName: string): void {
    try {
      LocalStorage.setItem(
        this.getSessionRefreshedAtKey(sessionName),
        Date.now().toString(),
      );
    } catch {
      // Best effort, as above.
    }
  }

  /*
   * Web Locks serialise the refresh across every tab of this origin. A
   * browser has them only over HTTPS and on localhost. Elsewhere the refresh
   * simply runs, beside those of other tabs, and the server gives them all
   * the same session.
   */
  private static async runWithSessionLock(
    sessionName: string,
    work: () => Promise<boolean>,
  ): Promise<boolean> {
    const locks: LockManager | undefined =
      typeof navigator !== "undefined" ? navigator.locks : undefined;

    if (!locks || typeof locks.request !== "function") {
      return await work();
    }

    return await locks.request(
      `oneuptime-session-refresh:${sessionName}`,
      work,
    );
  }

  protected static getLoginRoute(): Route {
    return new Route("/accounts/login");
  }

  protected static getForbiddenRoute(): Route {
    return new Route("/accounts/forbidden");
  }

  /*
   * In a browser, an error a page shows is said as getFriendlyMessage says
   * it (#8413). The client's own getFriendlyErrorMessage is for a log line
   * or a probe's check on a server: it hands on a developer's words - a
   * TypeError's, an answer the page could not read ("json is not
   * iterable"), "Network Error.", a gateway's page of HTML - and some two
   * hundred places in the front ends asked it for the words they draw: a
   * dashboard widget, a table's failed load, the sign-in page. Asked here,
   * it answers as getFriendlyMessage does, in a sentence ErrorExplanation
   * says in the reader's language, with the reference the server named.
   */
  public static override getFriendlyErrorMessage(error: unknown): string {
    return BaseAPI.getFriendlyMessage(error);
  }

  public static getFriendlyMessage(
    err: HTTPErrorResponse | Exception | unknown,
  ): string {
    /*
     * The sentences of an error nobody explained are written here: a card
     * that puts one in a sentence of its own (errorInSentence) says it to
     * the page's reader - Cloud or not, a master admin, a visitor (#7307).
     * Told here, as a page runs: the first time it asks for a message.
     */
    registerPageErrorReader();

    if (err instanceof HTTPErrorResponse) {
      /*
       * Every failure the server answers names a reference to its log lines
       * (Server/Utils/ServerErrorReference, UnexplainedServerError, #12828):
       * the sentence is built here from the reference, so ErrorExplanation
       * can read it back and draw it in the reader's language with a copy
       * button (#6836). A gateway's page never names one, so an answer that
       * does is the server's own, whatever its status.
       */
      const reference: string | null = readErrorReference(err.data);

      if (reference) {
        return BaseAPI.explainServerFailure(err.statedMessage, reference);
      }

      /*
       * A gateway's own 502 / 504 is a page, not a message: the server could
       * not be reached. A 504 the API itself answered is JSON whose message
       * says what happened — a read stopped at its time limit says it took
       * too long and what to try (issue #4707) — and that is what the reader
       * needs.
       */
      if (err.statusCode === 502 || err.statusCode === 504) {
        const apiMessage: string =
          err.statusCode === 504 ? BaseAPI.getJsonErrorMessage(err) : "";

        // ErrorExplanation draws SERVER_DOWN_MESSAGE as what to do next.
        return apiMessage || SERVER_DOWN_MESSAGE;
      }

      /*
       * A 413 a proxy answered - nginx's "413 Request Entity Too Large"
       * page, a load balancer's empty body, an API gateway's bare "Request
       * Too Long" - says that what was sent was too large, and what to do:
       * send less. It read as a failure the server could not explain, with
       * "Try again in a moment", which never helps (#8278). A 413 the API
       * wrote in a sentence of its own (the limit it holds a gzip body to)
       * is kept.
       */
      /*
       * What the answer says in words (statedMessage): an answer of a shape
       * nobody expected - { error: { code: 42 } } - states nothing, and is
       * read as one that says nothing, never drawn as its JSON (#8413).
       */
      const stated: string = err.statedMessage;

      if (
        err.statusCode === 413 &&
        (isErrorPage(stated) ||
          isEmptyErrorPhrase(stated) ||
          isTooLargePhrase(stated))
      ) {
        return UNEXPLAINED_ERROR_MESSAGES.tooLarge;
      }

      /*
       * The other statuses a gateway answers for a server it could not
       * reach - a load balancer's or an ingress's 503 while no app is
       * running, Cloudflare's 520 to 524 and 530 - are the server being
       * down too, when they come as a page or say nothing. A 503 the API
       * wrote itself, while it starts (StartupGate), is JSON whose message
       * says so, and is kept.
       */
      if (
        GATEWAY_DOWN_STATUSES.includes(err.statusCode) &&
        (isErrorPage(stated) || isEmptyErrorPhrase(stated))
      ) {
        return SERVER_DOWN_MESSAGE;
      }

      return BaseAPI.explainServerMessage(stated);
    }

    if (err instanceof Error) {
      return BaseAPI.explainThrownError(err);
    }

    if (typeof err === "string") {
      return BaseAPI.explainServerMessage(err);
    }

    /*
     * Never surface a raw object as "[object Object]" — pull a message
     * out of it (gateways/proxies often send `{ message }` or `{ error }`).
     * An object with neither is not something a person can read, so it
     * gets the sentence for a page that failed.
     */
    if (err && typeof err === "object") {
      const obj: { message?: unknown; error?: unknown } = err as {
        message?: unknown;
        error?: unknown;
      };
      if (typeof obj.message === "string" && obj.message) {
        return BaseAPI.explainServerMessage(obj.message);
      }
      if (typeof obj.error === "string" && obj.error) {
        return BaseAPI.explainServerMessage(obj.error);
      }
    }

    return UNEXPLAINED_ERROR_MESSAGES.page;
  }

  /*
   * A failure the server named its reference for. One it explained - a read
   * that took too long, a provider that did not answer - is said in its own
   * words, with what to do next and the reference after them (#12828). One
   * it could not explain - no words, "Server Error", a page, or the
   * sentence the server writes for that - is that sentence, with the
   * reference (#6836).
   */
  private static explainServerFailure(
    stated: string,
    reference: string,
  ): string {
    if (
      isEmptyErrorPhrase(stated) ||
      isErrorPage(stated) ||
      readUnexplainedError(stated)
    ) {
      return getUnexplainedServerErrorMessage(reference);
    }

    return getServerMessageWithReference({
      message: stated,
      reference: reference,
      isCloud: getErrorReader().isCloud,
    });
  }

  /*
   * A message as the reader should see it: as it came, in whatever script
   * it is written (#7536), unless it says nothing - "Server Error",
   * "Internal Server Error", an empty body - or is a page rather than a
   * message (a proxy's HTML for a 500 or a 404, which used to be shown as
   * its markup): then it becomes the sentence for a failure the server did
   * not explain. A 413's page says what was too large, above, while its
   * status is known.
   */
  private static explainServerMessage(message: string | undefined): string {
    if (isEmptyErrorPhrase(message) || isErrorPage(message)) {
      return UNEXPLAINED_ERROR_MESSAGES.server;
    }

    return message as string;
  }

  /*
   * What a thrown error says to a person (#6836). OneUptime's own
   * exceptions, and errors code threw with a message on purpose, are shown
   * as they are. These are not:
   * - a request that got no answer at all (APIException "Request failed to
   *   <url>. Network Error", fetch()'s TypeError "Failed to fetch"): the URL
   *   and the browser's words become "OneUptime could not be reached";
   * - the browser's own TypeError or ReferenceError ("Cannot read
   *   properties of undefined"): always a developer's words, so the
   *   sentence for a page that failed. A SyntaxError or RangeError is left
   *   as it is: it can be about what the person typed ("Invalid regular
   *   expression", JSON that does not parse);
   * - an error with no message: the sentence for a page that failed.
   */
  private static explainThrownError(err: Error): string {
    /*
     * An answer the page could not read (#8413): the page's failure, said as
     * the answer's kind - never in the words its code threw.
     */
    if (err instanceof UnreadableAnswerException) {
      return BaseAPI.explainUnreadableAnswer(err);
    }

    const message: string = (err.message || "").trim();

    if (
      err instanceof APIException &&
      (message.startsWith("Request failed to ") ||
        message === "No response received from server." ||
        message.toLowerCase().replace(/\.$/, "") === "network error")
    ) {
      return UNEXPLAINED_ERROR_MESSAGES.unreachable;
    }

    const isBrowsersOwnError: boolean =
      !(err instanceof Exception) &&
      (err.constructor === TypeError || err.constructor === ReferenceError);

    if (isBrowsersOwnError) {
      return FETCH_FAILED_MESSAGES.includes(message)
        ? UNEXPLAINED_ERROR_MESSAGES.unreachable
        : UNEXPLAINED_ERROR_MESSAGES.page;
    }

    if (!message) {
      return UNEXPLAINED_ERROR_MESSAGES.page;
    }

    return BaseAPI.explainServerMessage(message);
  }

  /*
   * What an answer the page could not read says to a person (#8413): the
   * server's failure with its reference, when the answer named one; for a
   * refusal or a failure (a 4xx or a 5xx), whatever such an answer says
   * when nothing in it can be read - a failure the server did not explain,
   * a gateway's server that is down, what was too large; and for a 2xx -
   * the server answered and the page's code failed to read it - the page
   * that failed. Never the words the page's code threw.
   */
  private static explainUnreadableAnswer(
    err: UnreadableAnswerException,
  ): string {
    if (err.reference) {
      return getUnexplainedServerErrorMessage(err.reference);
    }

    if (err.statusCode !== null && err.statusCode >= 400) {
      return BaseAPI.getFriendlyMessage(
        new HTTPErrorResponse(err.statusCode, {}, {}),
      );
    }

    return UNEXPLAINED_ERROR_MESSAGES.page;
  }

  /*
   * The message of a JSON error body — `{ error }` from the API's error
   * handler, `{ message }` from Response.sendErrorResponse — or "" for any
   * other body. A page (a gateway's HTML) is kept under `data` by
   * HTTPResponse, so it is never read as a message here.
   */
  private static getJsonErrorMessage(err: HTTPErrorResponse): string {
    const body: JSONObject | undefined = err.data;

    if (!body) {
      return "";
    }

    for (const key of ["error", "message"]) {
      const value: unknown = body[key];

      if (typeof value === "string" && value.trim()) {
        return value;
      }
    }

    return "";
  }
}

export default BaseAPI;
