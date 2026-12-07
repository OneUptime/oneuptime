import type { ExpressRouter } from "../Utils/Express";
import type {
  EnterpriseLicenseSnapshot,
  SeatUsage,
} from "./EnterpriseLicenseSnapshot";
import type BillingProvider from "../Types/Billing/BillingProvider";
import type BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import type { SessionAuditEvent } from "../../Types/AuditLog/AuditLogSessionEvent";
import type { SignInFailureAuditEvent } from "../../Types/AuditLog/AuditLogSignInFailure";
import type { SignInSettingsClearedAuditEvent } from "../../Types/AuditLog/AuditLogSignInSettingsCleared";
import type { StatusPageSessionAuditEvent } from "../../Types/AuditLog/AuditLogStatusPageSession";
import type DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import type { ProductBranding } from "../../Types/Branding/ProductBranding";
import type { HelpAndSupportSettings } from "../../Types/HelpAndSupport/HelpAndSupport";
import type { JSONObject } from "../../Types/JSON";
import type CloudMarketplace from "../../Types/Marketplace/CloudMarketplace";
import type ObjectID from "../../Types/ObjectID";
import type { SessionLengths } from "../../Types/UserSession/SessionLength";

/*
 * The contract between core (Apache-2.0, everything outside ee/) and the
 * enterprise module in ee/ (OneUptime Enterprise License).
 *
 * Core never imports ee. The App loader (packages/App/Utils/EnterpriseLoader.ts)
 * finds ee/Server/Index.ts at boot, requires it, checks it against this
 * interface and registers it with EnterpriseEdition. Everything in core that
 * behaves differently per edition asks EnterpriseEdition, never ee directly.
 */

export type EnterpriseServerModuleName = "oneuptime-enterprise";

export const ENTERPRISE_SERVER_MODULE_NAME: EnterpriseServerModuleName =
  "oneuptime-enterprise";

/*
 * The recording half of the audit log. Core's AuditLogService keeps these
 * public methods as thin delegates, so DatabaseService, ProjectService and the
 * user-notification services call exactly what they call today; on the
 * Community Edition there is no recorder and nothing is recorded.
 *
 * The signatures mirror AuditLogService's public methods one for one.
 */
export interface AuditLogRecorder {
  recordCreate<TModel extends BaseModel>(data: {
    model: TModel;
    createdItem: TModel;
    props: DatabaseCommonInteractionProps;
  }): Promise<void>;

  /*
   * `includeColumns`: what a write OneUptime makes for a person, round
   * DatabaseService's hooks, records although the model's audit
   * configuration leaves it out as OneUptime's own bookkeeping - the
   * exception an exception was merged into. AuditLogService.recordUpdate
   * says more.
   */
  recordUpdate<TModel extends BaseModel>(data: {
    model: TModel;
    before: TModel;
    updatedFields: JSONObject;
    itemId: ObjectID;
    props: DatabaseCommonInteractionProps;
    includeColumns?: Array<string> | undefined;
  }): Promise<void>;

  recordDelete<TModel extends BaseModel>(data: {
    model: TModel;
    deletedItem: TModel;
    itemId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<void>;

  /*
   * Someone downloaded a record's file - a packet capture's pcap file. The
   * entry names the record and who downloaded it; `downloadedItem` holds the
   * columns that say what was downloaded, recorded as the entry's fields.
   */
  recordDownload<TModel extends BaseModel>(data: {
    model: TModel;
    downloadedItem: TModel;
    itemId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<void>;

  /*
   * People's sessions (issue #6762): a sign-in, a sign-out, a session that
   * timed out or was revoked - each recorded in every project its person
   * is a member of that records audit logs (Types/AuditLog/
   * AuditLogSessionEvent). Several at once, for a revocation or a sweep
   * that ends many sessions.
   */
  recordSessionEvents(events: Array<SessionAuditEvent>): Promise<void>;

  /*
   * Failed sign-ins on existing accounts (issue #6788): each recorded in
   * every project the account's person is a member of that records audit
   * logs, as a session event is (Types/AuditLog/AuditLogSignInFailure).
   * Core hands over only the attempts its bound let through
   * (Server/Utils/AuditLog/FailedSignInAuditLog).
   */
  recordSignInFailures(events: Array<SignInFailureAuditEvent>): Promise<void>;

  /*
   * People's sign-in settings cleared (issue #9762): each person's recorded
   * in every project they are a member of that records audit logs, as their
   * sessions are, by whoever cleared them - a master admin, or an owner of
   * every project the person is in (#9820)
   * (Types/AuditLog/AuditLogSignInSettingsCleared). Several at once, for a
   * clear of everyone the server's SSO requirement covers, or of a
   * project's people.
   */
  recordSignInSettingsCleared(
    events: Array<SignInSettingsClearedAuditEvent>,
  ): Promise<void>;

  /*
   * A private status page's readers' sessions (issue #6790): a sign-in, a
   * sign-out, a session revoked - each recorded in the status page's
   * project only (Types/AuditLog/AuditLogStatusPageSession).
   */
  recordStatusPageSessionEvents(
    events: Array<StatusPageSessionAuditEvent>,
  ): Promise<void>;

  invalidateProjectSettings(projectId: ObjectID): void;
}

// A project as OneUptime Cloud's billing sees it when the project changes.
export interface ProjectBillingState {
  projectId: ObjectID;
  // The cloud marketplace that bills the project, or null for a card.
  billingMarketplace: CloudMarketplace | null;
}

/*
 * What OneUptime Cloud's billing does when a project is deleted or changes
 * plan: the cloud marketplaces (AWS, Microsoft, Google Cloud) and Vercel
 * Marketplace bill projects from the enterprise module, so ProjectService
 * tells it. ProjectService calls these only with billing on, and none of
 * them may fail the change it reports: each catches and logs what goes
 * wrong.
 */
export interface ProjectBillingHooks {
  /*
   * The projects are about to be deleted. A project a marketplace bills is
   * billed now for its usage since its last hourly report, while it is still
   * there to be priced.
   */
  beforeProjectsDelete(projects: Array<ProjectBillingState>): Promise<void>;

  /*
   * The projects were deleted. A Vercel resource is deleted on Vercel with
   * its project, and a marketplace purchase stops being billed against a
   * project that is gone.
   */
  afterProjectsDelete(projects: Array<ProjectBillingState>): Promise<void>;

  /*
   * A project a marketplace bills moved to another plan. A Vercel
   * resource's billing plan follows it.
   */
  afterMarketplacePlanChange(data: {
    projectId: ObjectID;
    billingMarketplace: CloudMarketplace;
    paymentProviderPlanId: string;
  }): Promise<void>;
}

export interface EnterpriseLicensingProvider {
  /*
   * Recomputes the snapshot from the cached inputs (token + stored columns)
   * and the current time, so expiry and grace boundaries are exact. A failed
   * refresh keeps the last good inputs; it never drops to "missing".
   */
  getSnapshot(): Promise<EnterpriseLicenseSnapshot>;

  /*
   * The synchronous twin for synchronous checks. Null until the first load
   * finished. Configuration checks (isFeatureAvailableSync) treat null as "not
   * licensed" (fail closed); runtime checks (isFeatureActive) treat it as
   * active, so an unknown license state never locks anyone out.
   */
  getCachedSnapshot(): EnterpriseLicenseSnapshot | null;

  refresh(): Promise<void>;

  // Drops this process's cached inputs; the next read reloads them.
  invalidate(): void;

  getSeatUsage(): Promise<SeatUsage | null>;

  /*
   * Throws when adding one more user would exceed the license's seat limit.
   * A no-op when billing is enabled or the license is not valid/grace.
   */
  assertSeatAvailableForNewUser(): Promise<void>;
}

export default interface EnterpriseServerModule {
  name: typeof ENTERPRISE_SERVER_MODULE_NAME;
  version: string;

  /*
   * Bounded by the loader with a timeout. Must not throw on a database blip,
   * and must not make network calls the boot has to wait for.
   */
  init(): Promise<void>;

  licensing: EnterpriseLicensingProvider;

  /*
   * The enterprise identity routers (SCIM provisioning, and on OneUptime
   * Cloud sign-in from Vercel Marketplace). Mounted at
   * ["/api/identity", "/"] right after core's identity routers
   * (authentication, reseller and single sign-on, which core serves in every
   * edition) and before the status page authentication router.
   * RULE for every router below: no layer without a route (no router.use), because
   * a path-less middleware in a router mounted at "/" or ahead of a core router
   * runs for requests meant for core routes.
   */
  getIdentityRouters(): Array<ExpressRouter>;

  // Mounted at "/api".
  getApiRouters(): Array<ExpressRouter>;

  // Mounted at "/api/admin/health" BEFORE core's AdminHealth router.
  getAdminHealthRouter(): ExpressRouter | null;

  // Requires the ee cron modules (RunCron registers at import time).
  registerWorkerJobs(): Promise<void>;

  getAuditLogRecorder(): AuditLogRecorder | null;

  /*
   * How this installation names and shows itself (Types/Branding/
   * ProductBranding.ts): null to show OneUptime's own name and logo, which is
   * what core does when the module has no such method at all. Synchronous,
   * because it is asked while a page, env.js or an email is being rendered:
   * the module answers from its own cache. Must not throw.
   */
  getProductBranding?(): ProductBranding | null;

  /*
   * The bytes of the logo getProductBranding's logoUrl shows - the
   * installation's own logo for light backgrounds - or null when it has
   * none, or getProductBranding would answer null. An email carries the
   * logo inside itself rather than load it from that address
   * (Utils/Mail/EmailCarriedLogos.ts). Synchronous, from the module's own
   * cache, as getProductBranding is. Must not throw.
   */
  getProductBrandingLogo?(): Buffer | null;

  /*
   * The payment provider OneUptime Cloud bills cards through (Stripe), or
   * null when this process has none: billing off, or no say in it. Core's
   * BillingService hands every payment-provider call to it, and answers as a
   * server without billing does when there is none. Synchronous, because it
   * is asked on every such call. Must not throw.
   */
  getBillingProvider?(): BillingProvider | null;

  /*
   * What OneUptime Cloud's marketplace billing does when a project is deleted
   * or changes plan, or null when this process has none (billing off).
   * Must not throw.
   */
  getProjectBillingHooks?(): ProjectBillingHooks | null;

  /*
   * How long sign-ins last on this server (Types/UserSession/
   * SessionLength.ts): the session lengths and idle timeouts a master admin
   * set on Admin Dashboard > Settings > Session Length, or null for none -
   * every sign-in lasting as it does on the Community Edition, which is
   * also what core does when the module has no such method at all. Asked at
   * every sign-in, renewal and request that carries a session, so it
   * answers from the module's own copy, read again once that is a little
   * old, and at once after forgetUserSessionLengths. Throws only while it
   * has never been read: a session check that cannot know the lengths
   * refuses, rather than let a session last longer than it may.
   */
  getUserSessionLengths?(): Promise<SessionLengths | null>;

  /*
   * Drops the module's copy of the session lengths, so the next ask reads
   * them again: they have just changed, on this server or on another one
   * (RealtimeAccessChanges). Must not throw.
   */
  forgetUserSessionLengths?(): void;

  /*
   * Where this server sends its people for help (Types/HelpAndSupport/
   * HelpAndSupport.ts): the support email, chat link, help link, Request
   * Demo, GitHub link, Give feedback, mobile app download and sign-in
   * invitation message set on Admin Dashboard > Settings > Help and Support,
   * or null for OneUptime's defaults. Asked by env.js, invitation screens,
   * account emails and docs, so the module answers from its own cache and
   * reloads when forgetHelpAndSupportSettings is called.
   */
  getHelpAndSupportSettings?(): Promise<HelpAndSupportSettings | null>;

  /*
   * Drops the module's copy of the help and support settings so the next ask
   * reads them again. Must not throw.
   */
  forgetHelpAndSupportSettings?(): void;

  /*
   * Seeds Admin Dashboard > Settings > Help and Support from the server's
   * configuration (HELP_AND_SUPPORT_* / Helm helpAndSupport.*) at first
   * boot, when nothing is saved yet. Must not throw.
   */
  seedHelpAndSupportFromConfiguration?(): Promise<void>;
}

const REQUIRED_MODULE_FUNCTIONS: ReadonlyArray<string> = [
  "init",
  "getIdentityRouters",
  "getApiRouters",
  "getAdminHealthRouter",
  "registerWorkerJobs",
  "getAuditLogRecorder",
];

// Hooks a module may leave out; core falls back to the Community Edition's answer.
const OPTIONAL_MODULE_FUNCTIONS: ReadonlyArray<string> = [
  "getProductBranding",
  "getProductBrandingLogo",
  "getBillingProvider",
  "getProjectBillingHooks",
  "getUserSessionLengths",
  "forgetUserSessionLengths",
  "getHelpAndSupportSettings",
  "forgetHelpAndSupportSettings",
  "seedHelpAndSupportFromConfiguration",
];

const REQUIRED_LICENSING_FUNCTIONS: ReadonlyArray<string> = [
  "getSnapshot",
  "getCachedSnapshot",
  "refresh",
  "invalidate",
  "getSeatUsage",
  "assertSeatAvailableForNewUser",
];

type LooseRecord = Record<string, unknown>;

const isRecord: (value: unknown) => value is LooseRecord = (
  value: unknown,
): value is LooseRecord => {
  return typeof value === "object" && value !== null;
};

export class EnterpriseServerModuleShape {
  /*
   * Every way `candidate` falls short of EnterpriseServerModule, as readable
   * sentences. Empty means the shape is right. Used by the loader (a wrong
   * shape is a broken build: fail fast) and by ee's own shape test.
   */
  public static findProblems(candidate: unknown): Array<string> {
    const problems: Array<string> = [];

    if (!isRecord(candidate)) {
      problems.push(
        `the module must export an object, but it exported ${candidate === null ? "null" : typeof candidate}`,
      );
      return problems;
    }

    if (candidate["name"] !== ENTERPRISE_SERVER_MODULE_NAME) {
      problems.push(
        `"name" must be "${ENTERPRISE_SERVER_MODULE_NAME}", but it is ${JSON.stringify(candidate["name"]) ?? "undefined"}`,
      );
    }

    if (
      typeof candidate["version"] !== "string" ||
      candidate["version"].trim().length === 0
    ) {
      problems.push(`"version" must be a non-empty string`);
    }

    for (const functionName of REQUIRED_MODULE_FUNCTIONS) {
      if (typeof candidate[functionName] !== "function") {
        problems.push(`"${functionName}" must be a function`);
      }
    }

    for (const functionName of OPTIONAL_MODULE_FUNCTIONS) {
      if (
        candidate[functionName] !== undefined &&
        typeof candidate[functionName] !== "function"
      ) {
        problems.push(`"${functionName}", when present, must be a function`);
      }
    }

    const licensing: unknown = candidate["licensing"];

    if (!isRecord(licensing)) {
      problems.push(`"licensing" must be an object`);
      return problems;
    }

    for (const functionName of REQUIRED_LICENSING_FUNCTIONS) {
      if (typeof licensing[functionName] !== "function") {
        problems.push(`"licensing.${functionName}" must be a function`);
      }
    }

    return problems;
  }

  /*
   * The router-contract check: describes every layer of `router` that is not a
   * route (a router.use middleware or sub-router). Empty means the router
   * cannot shadow a core route.
   */
  public static findLayersWithoutRoute(router: ExpressRouter): Array<string> {
    const stack: unknown = (router as unknown as LooseRecord)["stack"];

    if (!Array.isArray(stack)) {
      return ["the router has no layer stack (is it an express Router?)"];
    }

    const problems: Array<string> = [];

    stack.forEach((layer: unknown, index: number): void => {
      if (isRecord(layer) && layer["route"]) {
        return;
      }

      const name: string =
        isRecord(layer) && typeof layer["name"] === "string"
          ? layer["name"]
          : "<unknown>";
      const pattern: string =
        isRecord(layer) && layer["regexp"] instanceof RegExp
          ? layer["regexp"].toString()
          : "<no pattern>";

      problems.push(
        `layer ${index} ("${name}", ${pattern}) is a router.use() layer, not a route`,
      );
    });

    return problems;
  }
}
