import crypto from "crypto";
import GlobalCache from "../../Infrastructure/GlobalCache";
import CookieUtil from "../Cookie";
import { ExpressRequest, ExpressResponse } from "../Express";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ConnectCallbackUtil, {
  ConnectStartPage,
} from "../../../Types/Workspace/ConnectCallback";

/*
 * Every redirect-based flow that ends with OneUptime writing a Slack,
 * Microsoft Teams, GitHub or video call binding. A state minted for one flow
 * is never accepted by another, so a nonce issued for "sign in with Teams"
 * cannot be spent on the admin-consent callback, nor one issued for Slack on
 * the GitHub App installation callback, nor one issued for Zoom on the
 * Google Meet callback.
 */
export enum WorkspaceOAuthFlow {
  SlackInstall = "SlackInstall",
  SlackUserSignIn = "SlackUserSignIn",
  MicrosoftTeamsUserSignIn = "MicrosoftTeamsUserSignIn",
  MicrosoftTeamsAdminConsent = "MicrosoftTeamsAdminConsent",
  // Second leg of admin consent: the sign-in that proves which tenant it was.
  MicrosoftTeamsAdminConsentSignIn = "MicrosoftTeamsAdminConsentSignIn",
  /*
   * Connecting a person's Mattermost account. Mattermost has no sign-in
   * OneUptime can send people to, so the bot sends the account a direct
   * message with a one-use link: opened in the browser that asked, by the
   * member who asked, it proves they hold both the OneUptime account and
   * the Mattermost one (MattermostAPI).
   */
  MattermostUserSignIn = "MattermostUserSignIn",
  /*
   * Connecting a person's Matrix account: the bot sends the Matrix user a
   * direct message with a browser-bound single-use link (MatrixAPI).
   */
  MatrixUserSignIn = "MatrixUserSignIn",
  // Installing the GitHub App, which connects its repositories to a project.
  GitHubAppInstall = "GitHubAppInstall",
  /*
   * Connecting an installation of the GitHub App that already exists. GitHub
   * sends nobody back from an installation that is only reconfigured, so
   * the person signs in to GitHub instead, and OneUptime asks which
   * installations their GitHub account administers.
   */
  GitHubAppConnectExisting = "GitHubAppConnectExisting",
  /*
   * Picking one of those installations, when there is more than one. The
   * state carries the installations OneUptime confirmed, so the pick can
   * only be one of them.
   */
  GitHubAppChooseInstallation = "GitHubAppChooseInstallation",
  // The one-click Connect of a video call provider (VideoCallOAuthAPI).
  VideoCallZoomConnect = "VideoCallZoomConnect",
  VideoCallGoogleMeetConnect = "VideoCallGoogleMeetConnect",
  VideoCallMicrosoftTeamsConnect = "VideoCallMicrosoftTeamsConnect",
}

export interface WorkspaceOAuthStateRecord {
  flow: WorkspaceOAuthFlow;
  projectId: ObjectID;
  userId: ObjectID;
  /*
   * The page the flow was started from, which its callback sends the browser
   * back to (ConnectCallback): the project's settings unless the start said
   * the person's own settings.
   */
  startPage: ConnectStartPage;
  // Microsoft Entra tenant the flow is pinned to, when it is pinned to one.
  tenantId?: string | undefined;
  // OpenID Connect nonce the ID token returned by this flow must carry.
  oidcNonce?: string | undefined;
  /*
   * Whatever else the start decided for its callback: the video call
   * connection a sign-in reconnects. Recorded on the server like the rest,
   * so nothing in the redirect can change it.
   */
  payload?: JSONObject | undefined;
}

export interface CreatedWorkspaceOAuthState {
  state: string;
  oidcNonce?: string | undefined;
}

const STATE_NAMESPACE: string = "workspace-oauth-state";

// 32 random bytes, base64url encoded without padding, is always 43 characters.
const TOKEN_PATTERN: RegExp = /^[A-Za-z0-9_-]{43}$/;

/*
 * The `state` parameter of the Slack, Microsoft Teams and GitHub App connect
 * flows.
 *
 * The callbacks of those flows are unauthenticated by nature — Slack,
 * Microsoft and GitHub redirect the browser to them — and they write the
 * binding that everything downstream trusts: which workspace or tenant a
 * project's bot token belongs to, which chat identity acts as which OneUptime
 * user, and which GitHub App installation's repositories a project holds. So
 * the callback must not learn the project or the user from anything in the
 * redirect itself.
 *
 * The state is an opaque random token. What it stands for lives only on
 * the server, recorded by an authenticated route after checking the caller
 * may connect that project:
 *
 *  - it is single-use: the record is read and deleted in one atomic step, so
 *    a replayed or concurrently double-submitted state is refused;
 *  - it expires after EXPIRES_IN_SECONDS;
 *  - it is bound to the browser that started the flow. A random value is kept
 *    in an httpOnly cookie and only its hash is stored with the record, so a
 *    connect link handed to someone else (to complete with THEIR workspace
 *    or tenant) is refused at the callback, because their browser does not
 *    hold the cookie.
 *
 * The raw state is never stored either — the cache key is its SHA-256 — so a
 * read of the cache does not yield a usable state.
 *
 * A state says who started a flow and where, not that they may still finish
 * it: before a callback writes, it asks the start's question again of the
 * person the state names, as they are now (WorkspaceOAuthCallbackAccess).
 */
export default class WorkspaceOAuthState {
  /*
   * Long enough for an admin to get through a Microsoft or Slack sign-in with
   * MFA and read the consent screen; short enough that an abandoned state is
   * not a standing credential.
   */
  public static readonly EXPIRES_IN_SECONDS: number = 15 * 60;

  public static readonly BROWSER_BINDING_COOKIE_NAME: string =
    "oneuptime-workspace-oauth-binding";

  /*
   * Who may start a flow that binds a Slack workspace or Microsoft 365 tenant
   * to a project. These are the roles that could create that binding through
   * the CRUD API before creation was restricted to these flows.
   */
  public static readonly MANAGE_CONNECTION_PERMISSIONS: Array<Permission> = [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
  ];

  @CaptureSpan()
  public static async create(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    flow: WorkspaceOAuthFlow;
    projectId: ObjectID;
    userId: ObjectID;
    // Where the callback sends the browser back to; the project's settings by default.
    startPage?: ConnectStartPage | undefined;
    tenantId?: string | undefined;
    includeOidcNonce?: boolean | undefined;
    payload?: JSONObject | undefined;
  }): Promise<CreatedWorkspaceOAuthState> {
    /*
     * One binding value per browser, reused while it lasts, so two flows
     * started in two tabs do not invalidate each other.
     */
    const existingBinding: string | undefined =
      CookieUtil.getCookieFromExpressRequest(
        data.req,
        WorkspaceOAuthState.BROWSER_BINDING_COOKIE_NAME,
      );

    const browserBinding: string = WorkspaceOAuthState.isWellFormedToken(
      existingBinding,
    )
      ? existingBinding
      : WorkspaceOAuthState.generateToken();

    CookieUtil.setCookie(
      data.res,
      WorkspaceOAuthState.BROWSER_BINDING_COOKIE_NAME,
      browserBinding,
      {
        maxAge: WorkspaceOAuthState.EXPIRES_IN_SECONDS * 1000,
        httpOnly: true,
      },
    );

    const state: string = WorkspaceOAuthState.generateToken();
    const oidcNonce: string | undefined = data.includeOidcNonce
      ? WorkspaceOAuthState.generateToken()
      : undefined;

    const record: JSONObject = {
      flow: data.flow,
      projectId: data.projectId.toString(),
      userId: data.userId.toString(),
      startPage: data.startPage || ConnectStartPage.ProjectSettings,
      browserBindingHash: WorkspaceOAuthState.hash(browserBinding),
      expiresAt: new Date(
        Date.now() + WorkspaceOAuthState.EXPIRES_IN_SECONDS * 1000,
      ).toISOString(),
    };

    if (data.tenantId) {
      record["tenantId"] = data.tenantId;
    }

    if (oidcNonce) {
      record["oidcNonce"] = oidcNonce;
    }

    if (data.payload) {
      record["payload"] = data.payload;
    }

    await GlobalCache.setString(
      STATE_NAMESPACE,
      WorkspaceOAuthState.hash(state),
      JSON.stringify(record),
      {
        expiresInSeconds: WorkspaceOAuthState.EXPIRES_IN_SECONDS,
      },
    );

    return oidcNonce ? { state, oidcNonce } : { state };
  }

  /*
   * Spends a state. Returns what it stood for, or null when it must be
   * refused: unknown, expired, already used, minted for a different flow, or
   * presented by a browser other than the one that started the flow.
   *
   * The record is deleted before any of those checks run, so a state is burnt
   * by its first presentation whatever the outcome — a failed attempt cannot
   * be retried with a different cookie.
   */
  @CaptureSpan()
  public static async consume(data: {
    req: ExpressRequest;
    state: string | undefined;
    flows: Array<WorkspaceOAuthFlow>;
  }): Promise<WorkspaceOAuthStateRecord | null> {
    if (!WorkspaceOAuthState.isWellFormedToken(data.state)) {
      logger.debug("Workspace OAuth callback refused: malformed state.");
      return null;
    }

    const rawRecord: string | null = await GlobalCache.getAndDeleteString(
      STATE_NAMESPACE,
      WorkspaceOAuthState.hash(data.state),
    );

    return WorkspaceOAuthState.readRecord({
      req: data.req,
      rawRecord: rawRecord,
      flows: data.flows,
    });
  }

  /*
   * Reads a state without spending it, refused for every reason consume
   * refuses one. For a page that shows what a state offers before the person
   * picks - the GitHub installations their account administers - while the
   * pick itself goes through the callback that spends it.
   */
  @CaptureSpan()
  public static async peek(data: {
    req: ExpressRequest;
    state: string | undefined;
    flows: Array<WorkspaceOAuthFlow>;
  }): Promise<WorkspaceOAuthStateRecord | null> {
    if (!WorkspaceOAuthState.isWellFormedToken(data.state)) {
      logger.debug("Workspace OAuth state refused: malformed state.");
      return null;
    }

    const rawRecord: string | null = await GlobalCache.getString(
      STATE_NAMESPACE,
      WorkspaceOAuthState.hash(data.state),
    );

    return WorkspaceOAuthState.readRecord({
      req: data.req,
      rawRecord: rawRecord,
      flows: data.flows,
    });
  }

  /*
   * What a stored record stands for, or null when it must be refused:
   * missing, unreadable, minted for another flow, expired, or presented by a
   * browser other than the one that started the flow.
   */
  private static readRecord(data: {
    req: ExpressRequest;
    rawRecord: string | null;
    flows: Array<WorkspaceOAuthFlow>;
  }): WorkspaceOAuthStateRecord | null {
    const rawRecord: string | null = data.rawRecord;

    if (!rawRecord) {
      logger.debug(
        "Workspace OAuth callback refused: state is unknown, expired, or already used.",
      );
      return null;
    }

    let record: JSONObject;

    try {
      record = JSON.parse(rawRecord) as JSONObject;
    } catch {
      return null;
    }

    const flow: WorkspaceOAuthFlow = record["flow"] as WorkspaceOAuthFlow;

    if (!data.flows.includes(flow)) {
      logger.warn(
        `Workspace OAuth callback refused: state was issued for ${String(flow)}, not ${data.flows.join(" / ")}.`,
      );
      return null;
    }

    const expiresAt: number = Date.parse(String(record["expiresAt"]));

    if (Number.isNaN(expiresAt) || expiresAt <= Date.now()) {
      logger.debug("Workspace OAuth callback refused: state has expired.");
      return null;
    }

    const browserBinding: string | undefined =
      CookieUtil.getCookieFromExpressRequest(
        data.req,
        WorkspaceOAuthState.BROWSER_BINDING_COOKIE_NAME,
      );

    if (
      !WorkspaceOAuthState.isWellFormedToken(browserBinding) ||
      !WorkspaceOAuthState.hashesMatch(
        WorkspaceOAuthState.hash(browserBinding),
        String(record["browserBindingHash"] || ""),
      )
    ) {
      logger.warn(
        "Workspace OAuth callback refused: completed in a different browser from the one that started it.",
      );
      return null;
    }

    const projectId: string = String(record["projectId"] || "");
    const userId: string = String(record["userId"] || "");

    if (!projectId || !userId) {
      return null;
    }

    return {
      flow,
      projectId: new ObjectID(projectId),
      userId: new ObjectID(userId),
      // A record written before start pages were recorded goes to the project's settings.
      startPage: ConnectCallbackUtil.readStartPage(record["startPage"]),
      tenantId: (record["tenantId"] as string | undefined) || undefined,
      oidcNonce: (record["oidcNonce"] as string | undefined) || undefined,
      payload:
        record["payload"] &&
        typeof record["payload"] === "object" &&
        !Array.isArray(record["payload"])
          ? (record["payload"] as JSONObject)
          : undefined,
    };
  }

  private static generateToken(): string {
    return crypto.randomBytes(32).toString("base64url");
  }

  private static isWellFormedToken(value: unknown): value is string {
    return typeof value === "string" && TOKEN_PATTERN.test(value);
  }

  private static hash(value: string): string {
    return crypto.createHash("sha256").update(value).digest("hex");
  }

  private static hashesMatch(a: string, b: string): boolean {
    const bufferA: Buffer = Buffer.from(a, "utf8");
    const bufferB: Buffer = Buffer.from(b, "utf8");

    return (
      bufferA.length === bufferB.length &&
      crypto.timingSafeEqual(bufferA, bufferB)
    );
  }
}
